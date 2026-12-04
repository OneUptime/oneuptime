/*
 * THE REQUESTS THE PAGE HAS SENT AND IS WAITING ON.
 *
 * Every request the browser's API client sends (API.fetch) is handed here as
 * it leaves, and from here to each watcher. A watcher learns when the
 * requests it cares about have all come back by waiting on them: a
 * dashboard's auto-refresh starts its next round only once the reads its
 * last round sent have all answered (RequestRound, UseDashboardRefresh), so
 * a slow backend is not sent every widget's reads again on top of the ones
 * it is still working on (#12438).
 *
 * A watcher is told of a request and nothing else: it cannot change it, and
 * one that throws changes nothing for the request or for the other watchers.
 */

export type RequestWatcher = (request: Promise<unknown>) => void;

export default class RequestsInFlight {
  private static watchers: Set<RequestWatcher> = new Set<RequestWatcher>();

  /*
   * Hands the watcher each request sent from now on, until the function
   * this returns is called.
   */
  public static watch(watcher: RequestWatcher): () => void {
    RequestsInFlight.watchers.add(watcher);

    return (): void => {
      RequestsInFlight.watchers.delete(watcher);
    };
  }

  // A request that has just left: told to every watcher.
  public static add(request: Promise<unknown>): void {
    // A copy, so a watcher that stops watching while it is told is safe.
    for (const watcher of Array.from(RequestsInFlight.watchers)) {
      try {
        watcher(request);
      } catch {
        // A watcher never changes the fate of the request it is told of.
      }
    }
  }

  public static getWatcherCount(): number {
    return RequestsInFlight.watchers.size;
  }
}
