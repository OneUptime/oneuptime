import RequestRound from "./API/RequestRound";
import {
  MutableRefObject,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * A DASHBOARD'S REFRESHES, AND WHEN EACH ONE IS DONE.
 *
 * The board counts its refreshes (refreshTick); each widget reads again when
 * the count it is handed changes. Each refresh is a round (RequestRound):
 * it is done once the reads it sent have all answered.
 *
 * Both dashboard shells (the authenticated DashboardView and the public
 * DashboardViewPage) hand autoRefresh to useVisibilityAwareInterval, which
 * starts no new refresh while the promise of its last one is pending. And
 * autoRefresh sends nothing while the last refresh's reads - an earlier
 * tick's, or a press of Refresh - are still on their way back. So a board
 * whose reads take longer than its interval skips a refresh instead of
 * sending every widget's reads again on top of the ones the backend is
 * still working on (#12438). Before, a refresh returned nothing, and every
 * tick sent a whole round whatever was still in flight: more load exactly
 * when the backend was slowest.
 *
 * refresh is for the Refresh button: it refreshes now, whatever is in
 * flight. refresh and autoRefresh are identity-stable for the life of the
 * board.
 */

// How long a round waits after its last answer for a read sent off the back of it.
export const DASHBOARD_REFRESH_QUIET_PERIOD_IN_MS: number = 100;

/*
 * The longest a refresh's round lasts. Above the 58 seconds a read can take
 * before ClickHouse gives up on it (ClickhouseConfig's request_timeout) and
 * the minute a gateway allows, so only a read that is stuck reaches it: one
 * stuck read cannot stop a board's auto-refresh for good.
 */
export const DASHBOARD_REFRESH_MAX_WAIT_IN_MS: number = 2 * 60 * 1000;

export interface DashboardRefreshOptions {
  /*
   * Told each time the board refreshes, before its widgets are: what the
   * page shows of it (a moment of "Refreshing", the time it was updated).
   * Not told of an auto-refresh that sent nothing.
   */
  onRefresh?: (() => void) | undefined;
}

export interface DashboardRefresh {
  // The board's refresh count, to hand every widget.
  refreshTick: number;
  /*
   * Every widget reads again, now. Settles once the reads that sent have
   * all answered, or DASHBOARD_REFRESH_MAX_WAIT_IN_MS from now. It never
   * rejects.
   */
  refresh: () => Promise<void>;
  /*
   * The board's auto-refresh: refresh(), unless the last refresh is not
   * done yet - then nothing is sent, and the promise is the last refresh's.
   */
  autoRefresh: () => Promise<void>;
}

// A refresh's round, and the promise that settles once it is over.
interface RefreshInFlight {
  round: RequestRound;
  settled: Promise<void>;
}

export type UseDashboardRefreshFunction = (
  options?: DashboardRefreshOptions,
) => DashboardRefresh;

const useDashboardRefresh: UseDashboardRefreshFunction = (
  options?: DashboardRefreshOptions,
): DashboardRefresh => {
  const [refreshTick, setRefreshTick] = useState<number>(0);

  const onRefreshRef: MutableRefObject<(() => void) | undefined> = useRef<
    (() => void) | undefined
  >(options?.onRefresh);
  onRefreshRef.current = options?.onRefresh;

  // Rounds whose widgets have not yet been told to read.
  const startingRoundsRef: MutableRefObject<Array<RequestRound>> = useRef<
    Array<RequestRound>
  >([]);

  // Every round not yet over, ended when the board leaves the page.
  const openRoundsRef: MutableRefObject<Set<RequestRound>> = useRef<
    Set<RequestRound>
  >(new Set<RequestRound>());

  // The last refresh, done or not.
  const lastRefreshRef: MutableRefObject<RefreshInFlight | null> =
    useRef<RefreshInFlight | null>(null);

  const refresh: () => Promise<void> = useCallback((): Promise<void> => {
    const round: RequestRound = new RequestRound({
      quietPeriodInMs: DASHBOARD_REFRESH_QUIET_PERIOD_IN_MS,
      maxWaitInMs: DASHBOARD_REFRESH_MAX_WAIT_IN_MS,
    });

    openRoundsRef.current.add(round);
    startingRoundsRef.current.push(round);

    const settled: Promise<void> = round.settled.then(() => {
      openRoundsRef.current.delete(round);
    });

    lastRefreshRef.current = { round, settled };

    onRefreshRef.current?.();

    setRefreshTick((previous: number) => {
      return previous + 1;
    });

    return settled;
  }, []);

  const autoRefresh: () => Promise<void> = useCallback((): Promise<void> => {
    const lastRefresh: RefreshInFlight | null = lastRefreshRef.current;

    if (lastRefresh && !lastRefresh.round.getIsOver()) {
      return lastRefresh.settled;
    }

    return refresh();
  }, [refresh]);

  /*
   * The widgets have been handed the new count, and have sent their reads:
   * a component's effects run after those of everything it draws, and each
   * widget reads in an effect.
   */
  useEffect(() => {
    const startedRounds: Array<RequestRound> = startingRoundsRef.current;
    startingRoundsRef.current = [];

    for (const round of startedRounds) {
      round.allStarted();
    }
  }, [refreshTick]);

  useEffect(() => {
    const openRounds: Set<RequestRound> = openRoundsRef.current;

    return () => {
      for (const round of Array.from(openRounds)) {
        round.end();
      }

      openRounds.clear();
      startingRoundsRef.current = [];
    };
  }, []);

  return { refreshTick, refresh, autoRefresh };
};

export default useDashboardRefresh;
