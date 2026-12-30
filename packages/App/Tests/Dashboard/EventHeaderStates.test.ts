import { getEventHeaderStates } from "../../FeatureSet/Dashboard/src/Components/EventView/EventHeaderStates";
import type { EventStateItem } from "../../FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import { EventStateTimelineDate } from "../../FeatureSet/Dashboard/src/Utils/EventDuration";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import Label from "Common/Models/DatabaseModels/Label";
import { Black } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import ObjectID from "Common/Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * THE STATES AN EVENT'S HEADER DRAWS (#22021): the ones the record is
 * offered, and every one it is or has been in.
 *
 * The strip says when the record came into each of its states. A project
 * that archives "Investigating" today still wants to see who took last
 * week's incident into it - but nobody is offered to move there.
 */

const CREATED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
const ACKNOWLEDGED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";
const INVESTIGATING: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3";
const RENEWED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa4";
const RESOLVED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa5";
const CERTIFICATE_LABEL: string = "33333333-3333-4333-8333-333333333331";
const DISK_LABEL: string = "33333333-3333-4333-8333-333333333332";

const label: (id: string) => Label = (id: string): Label => {
  const item: Label = new Label();
  item._id = id;
  return item;
};

const state: (
  id: string,
  name: string,
  order: number,
  more?: Partial<AlertState>,
) => AlertState = (
  id: string,
  name: string,
  order: number,
  more: Partial<AlertState> = {},
): AlertState => {
  const item: AlertState = new AlertState();
  item._id = id;
  item.name = name;
  item.order = order;
  item.color = new Color("#10b981");
  return Object.assign(item, more);
};

const STATES: Array<AlertState> = [
  state(CREATED, "Created", 1),
  state(ACKNOWLEDGED, "Acknowledged", 2),
  state(INVESTIGATING, "Investigating", 3, { isArchived: true }),
  state(RENEWED, "Certificate renewed", 4, {
    onlyForLabels: [label(CERTIFICATE_LABEL)],
  }),
  state(RESOLVED, "Resolved", 5),
];

const wasIn: (stateId: string) => EventStateTimelineDate = (
  stateId: string,
): EventStateTimelineDate => {
  return { stateId: stateId, startsAt: new Date("2026-09-14T18:00:00.000Z") };
};

const namesOf: (items: Array<EventStateItem>) => Array<string> = (
  items: Array<EventStateItem>,
): Array<string> => {
  return items.map((item: EventStateItem): string => {
    return item.name;
  });
};

const offered: (items: Array<EventStateItem>) => Array<string> = (
  items: Array<EventStateItem>,
): Array<string> => {
  return namesOf(
    items.filter((item: EventStateItem): boolean => {
      return item.isOffered !== false;
    }),
  );
};

describe("the states an event's header draws", () => {
  test("are the project's, in its order, without an archived one", () => {
    const items: Array<EventStateItem> = getEventHeaderStates({
      states: STATES,
      labels: null,
      currentStateId: CREATED,
      timeline: [wasIn(CREATED)],
    });

    // Labels nobody read limit nothing.
    expect(namesOf(items)).toEqual([
      "Created",
      "Acknowledged",
      "Certificate renewed",
      "Resolved",
    ]);
    expect(offered(items)).toEqual(namesOf(items));
    expect(items[1]).toEqual({
      id: ACKNOWLEDGED,
      name: "Acknowledged",
      color: new Color("#10b981"),
      order: 2,
      isOffered: true,
    });
  });

  test("leave out a state that is only for other labels", () => {
    expect(
      namesOf(
        getEventHeaderStates({
          states: STATES,
          labels: [label(DISK_LABEL)],
          currentStateId: CREATED,
          timeline: [wasIn(CREATED)],
        }),
      ),
    ).toEqual(["Created", "Acknowledged", "Resolved"]);
    expect(
      namesOf(
        getEventHeaderStates({
          states: STATES,
          labels: [label(CERTIFICATE_LABEL)],
          currentStateId: CREATED,
          timeline: [wasIn(CREATED)],
        }),
      ),
    ).toEqual(["Created", "Acknowledged", "Certificate renewed", "Resolved"]);
  });

  test("keep an archived state the record was in, which nobody is offered to move to", () => {
    const items: Array<EventStateItem> = getEventHeaderStates({
      states: STATES,
      labels: [label(DISK_LABEL)],
      currentStateId: RESOLVED,
      timeline: [wasIn(CREATED), wasIn(INVESTIGATING), wasIn(RESOLVED)],
    });

    expect(namesOf(items)).toEqual([
      "Created",
      "Acknowledged",
      "Investigating",
      "Resolved",
    ]);
    expect(offered(items)).toEqual(["Created", "Acknowledged", "Resolved"]);
  });

  test("keep the state it is in, whatever became of the state or of the labels", () => {
    for (const currentStateId of [INVESTIGATING, RENEWED]) {
      const items: Array<EventStateItem> = getEventHeaderStates({
        states: STATES,
        labels: [label(DISK_LABEL)],
        currentStateId: currentStateId,
        // Before the timeline is read as well.
        timeline: [],
      });

      expect(
        items.find((item: EventStateItem): boolean => {
          return item.id === currentStateId;
        })?.isOffered,
      ).toBe(false);
      expect(items).toHaveLength(4);
    }
  });

  test("a row of the timeline without a state brings none", () => {
    expect(
      namesOf(
        getEventHeaderStates({
          states: STATES,
          labels: [],
          currentStateId: undefined,
          timeline: [{ startsAt: new Date("2026-09-14T18:00:00.000Z") }],
        }),
      ),
    ).toEqual(["Created", "Acknowledged", "Resolved"]);
  });

  test("a state without a colour or a place is drawn in black, and has none", () => {
    const bare: AlertState = new AlertState();
    bare.id = new ObjectID(CREATED);
    bare.name = "Open";

    expect(
      getEventHeaderStates({
        states: [bare],
        labels: null,
        currentStateId: undefined,
        timeline: [],
      }),
    ).toEqual([
      {
        id: CREATED,
        name: "Open",
        color: Black,
        order: undefined,
        isOffered: true,
      },
    ]);
  });
});
