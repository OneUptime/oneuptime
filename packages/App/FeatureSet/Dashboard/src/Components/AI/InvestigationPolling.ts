import { JSONObject } from "Common/Types/JSON";
import { useEffect } from "react";

/*
 * When the AI investigation card reads its investigation again (#12430).
 *
 * It used to look every 2.5 seconds while a run was going and every 30
 * seconds after, for as long as its page was open: in a hidden tab, on a
 * resolved incident, for good. Now:
 *
 *  - while the tab is hidden it reads nothing; shown again, it reads at
 *    once if a look was due meanwhile (useVisibilityAwareInterval), and a
 *    card that opens in a hidden tab reads first when it is shown;
 *  - a run that is going - or a finished one whose report or code-fix
 *    recommendation is still being written - is read every 2.5 seconds;
 *  - with no run, it looks a few times more, quickly, for one about to be
 *    queued;
 *  - after that, it looks every 30 seconds, for a run started later, a new
 *    one or a verdict given elsewhere - except on a resolved incident or
 *    alert. Nothing starts an investigation of one by itself (a follow-up
 *    check, or the end of a rule's wait, only investigates an open one), so
 *    its card looks no more; what its reader does on it - Try again,
 *    Investigate now - is read at once, and a run that starts is followed
 *    until it settles.
 *
 * Every look is spread by up to 10% either way, so the cards of many tabs
 * do not ask in step. What each look brings is cut down too: see
 * Common/Types/AI/InvestigationPanelRead.
 */

// While a run is going, or a new one may be about to be queued.
export const POLL_INTERVAL_MS: number = 2500;
// Once the run has settled, or no run came.
export const SETTLED_POLL_INTERVAL_MS: number = 30_000;
/*
 * A new incident can render before its asynchronous AI run has been enqueued.
 * Retry briefly so queued work appears immediately, then fall back to the
 * quieter settled cadence supported by the completed-report API.
 */
export const MAX_DISCOVERY_POLLS: number = 4;

export interface InvestigationPollState {
  // The card has read its subject's investigation (or failed to).
  hasLoaded: boolean;
  /*
   * A run is going, or a finished one is still writing its report or its
   * code-fix recommendation.
   */
  isRunInProgress: boolean;
  // The subject has a run.
  hasRun: boolean;
  // The quick looks for a run taken so far.
  discoveryPollCount: number;
  // The server answers the settled card's questions (not an old replica).
  supportsSettledPolling: boolean;
  // The incident or alert is resolved now.
  isRecordResolved: boolean;
}

// How long until the card's next look, or null when it takes none.
export function getInvestigationPollIntervalInMs(
  state: InvestigationPollState,
): number | null {
  if (!state.hasLoaded) {
    return null;
  }

  if (state.isRunInProgress) {
    return POLL_INTERVAL_MS;
  }

  if (!state.hasRun && state.discoveryPollCount < MAX_DISCOVERY_POLLS) {
    return POLL_INTERVAL_MS;
  }

  if (!state.supportsSettledPolling || state.isRecordResolved) {
    return null;
  }

  return SETTLED_POLL_INTERVAL_MS;
}

export function isDocumentHidden(): boolean {
  return (
    typeof document !== "undefined" && document.visibilityState === "hidden"
  );
}

/*
 * Runs `read` now, or - in a tab that is hidden - once the tab is shown:
 * a card opened in a background tab reads nothing until someone looks at
 * it. Again whenever `read` changes (a new subject).
 */
export function useReadWhenShown(read: () => void): void {
  useEffect(() => {
    if (!isDocumentHidden()) {
      read();
      return undefined;
    }

    const readOnceShown: () => void = (): void => {
      if (isDocumentHidden()) {
        return;
      }

      document.removeEventListener("visibilitychange", readOnceShown);
      read();
    };

    document.addEventListener("visibilitychange", readOnceShown);

    return () => {
      document.removeEventListener("visibilitychange", readOnceShown);
    };
  }, [read]);
}

export interface HeldEvents {
  eventsJson: Array<JSONObject>;
  hasEarlierEvents: boolean;
}

/*
 * The run's events the card holds, with the ones after them it was just
 * sent: the newest `maxEvents` of them, and whether earlier ones were left
 * out - the card holds no more of a run than it is ever sent whole. An
 * event it already holds is not added again.
 */
export function addEventsSince(data: {
  held: HeldEvents;
  eventsSince: Array<JSONObject>;
  maxEvents: number;
}): HeldEvents {
  const heldIds: Set<string> = new Set<string>(
    data.held.eventsJson.map((event: JSONObject): string => {
      return String(event["_id"] || "");
    }),
  );
  const added: Array<JSONObject> = data.eventsSince.filter(
    (event: JSONObject): boolean => {
      const id: string = String(event["_id"] || "");
      return !id || !heldIds.has(id);
    },
  );

  if (added.length === 0) {
    return data.held;
  }

  const all: Array<JSONObject> = [...data.held.eventsJson, ...added];

  if (all.length <= data.maxEvents) {
    return { eventsJson: all, hasEarlierEvents: data.held.hasEarlierEvents };
  }

  return {
    eventsJson: all.slice(all.length - data.maxEvents),
    hasEarlierEvents: true,
  };
}
