import {
  addEventsSince,
  getInvestigationPollIntervalInMs,
  HeldEvents,
  InvestigationPollState,
  MAX_DISCOVERY_POLLS,
  POLL_INTERVAL_MS,
  SETTLED_POLL_INTERVAL_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AI/InvestigationPolling";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * #12430: when the AI investigation card looks at its investigation again,
 * and how it adds the events it is sent to the ones it holds. The card
 * itself is driven in InvestigationPanel.test.tsx.
 */

function state(
  changes: Partial<InvestigationPollState> = {},
): InvestigationPollState {
  return {
    hasLoaded: true,
    isRunInProgress: false,
    hasRun: true,
    discoveryPollCount: 0,
    supportsSettledPolling: true,
    isRecordResolved: false,
    ...changes,
  };
}

describe("getInvestigationPollIntervalInMs", () => {
  test("nothing before the card's first read has landed", () => {
    expect(
      getInvestigationPollIntervalInMs(
        state({ hasLoaded: false, isRunInProgress: true }),
      ),
    ).toBeNull();
  });

  test("a run in progress is followed closely, resolved record or not", () => {
    expect(
      getInvestigationPollIntervalInMs(state({ isRunInProgress: true })),
    ).toBe(POLL_INTERVAL_MS);
    expect(
      getInvestigationPollIntervalInMs(
        state({ isRunInProgress: true, isRecordResolved: true }),
      ),
    ).toBe(POLL_INTERVAL_MS);
  });

  test("with no run, a few quick looks for one about to be queued, then the settled watch", () => {
    for (let count: number = 0; count < MAX_DISCOVERY_POLLS; count++) {
      expect(
        getInvestigationPollIntervalInMs(
          state({ hasRun: false, discoveryPollCount: count }),
        ),
      ).toBe(POLL_INTERVAL_MS);
    }

    expect(
      getInvestigationPollIntervalInMs(
        state({ hasRun: false, discoveryPollCount: MAX_DISCOVERY_POLLS }),
      ),
    ).toBe(SETTLED_POLL_INTERVAL_MS);
  });

  test("a settled run is watched every 30 seconds on an open record", () => {
    expect(getInvestigationPollIntervalInMs(state())).toBe(
      SETTLED_POLL_INTERVAL_MS,
    );
  });

  test("a resolved record takes no settled look: with a settled run, or once the quick looks found none", () => {
    expect(
      getInvestigationPollIntervalInMs(state({ isRecordResolved: true })),
    ).toBeNull();
    expect(
      getInvestigationPollIntervalInMs(
        state({
          isRecordResolved: true,
          hasRun: false,
          discoveryPollCount: MAX_DISCOVERY_POLLS,
        }),
      ),
    ).toBeNull();
    // The quick looks for a run about to be queued still happen.
    expect(
      getInvestigationPollIntervalInMs(
        state({ isRecordResolved: true, hasRun: false }),
      ),
    ).toBe(POLL_INTERVAL_MS);
  });

  test("a server that answers no settled watch gets none", () => {
    expect(
      getInvestigationPollIntervalInMs(
        state({ supportsSettledPolling: false }),
      ),
    ).toBeNull();
    expect(
      getInvestigationPollIntervalInMs(
        state({
          supportsSettledPolling: false,
          hasRun: false,
          discoveryPollCount: MAX_DISCOVERY_POLLS,
        }),
      ),
    ).toBeNull();
  });
});

describe("addEventsSince", () => {
  function eventAt(sequence: number): JSONObject {
    return { _id: `event-${sequence}`, sequence };
  }

  function sequencesOf(held: HeldEvents): Array<unknown> {
    return held.eventsJson.map((event: JSONObject): unknown => {
      return event["sequence"];
    });
  }

  test("the events sent go after the ones the card holds", () => {
    const added: HeldEvents = addEventsSince({
      held: { eventsJson: [eventAt(1), eventAt(2)], hasEarlierEvents: false },
      eventsSince: [eventAt(3), eventAt(4)],
      maxEvents: 500,
    });

    expect(sequencesOf(added)).toEqual([1, 2, 3, 4]);
    expect(added.hasEarlierEvents).toBe(false);
  });

  test("nothing sent: the card's events are kept as they are", () => {
    const held: HeldEvents = {
      eventsJson: [eventAt(1)],
      hasEarlierEvents: true,
    };

    expect(addEventsSince({ held, eventsSince: [], maxEvents: 500 })).toBe(
      held,
    );
  });

  test("an event the card holds already is not added again", () => {
    const added: HeldEvents = addEventsSince({
      held: { eventsJson: [eventAt(1), eventAt(2)], hasEarlierEvents: false },
      eventsSince: [eventAt(2), eventAt(3)],
      maxEvents: 500,
    });

    expect(sequencesOf(added)).toEqual([1, 2, 3]);
  });

  test("past the most it holds, the newest are kept and earlier ones are said to be left out", () => {
    const added: HeldEvents = addEventsSince({
      held: {
        eventsJson: [eventAt(1), eventAt(2), eventAt(3)],
        hasEarlierEvents: false,
      },
      eventsSince: [eventAt(4), eventAt(5)],
      maxEvents: 4,
    });

    expect(sequencesOf(added)).toEqual([2, 3, 4, 5]);
    expect(added.hasEarlierEvents).toBe(true);
  });

  test("a run whose earlier events were left out still says so", () => {
    const added: HeldEvents = addEventsSince({
      held: { eventsJson: [eventAt(9)], hasEarlierEvents: true },
      eventsSince: [eventAt(10)],
      maxEvents: 500,
    });

    expect(sequencesOf(added)).toEqual([9, 10]);
    expect(added.hasEarlierEvents).toBe(true);
  });
});
