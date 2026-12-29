import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * The schedule calendar has to say that a shift is COVERED, not merely who is
 * covering it.
 *
 * Before this, an overridden window was relabelled to the substitute and drawn
 * in the substitute's own colour - a block indistinguishable from an ordinary
 * rotation shift. The screen was correct and unreadable at the same time: it
 * named the right person to page, while giving the reader no way to learn that
 * the roster says somebody else, whose shift it was, when the substitution
 * expires, or whether it reaches every policy or only one. Someone checking
 * "am I covered on Thursday?" could look straight at the answer and not see it.
 *
 * These tests drive the real LayersPreview against a mocked ModelAPI and assert
 * on the four surfaces that now carry the substitution: the calendar block
 * itself (label, stripe colour, class and tooltip), the overrides card above
 * the grid, the legend, and the "on call right now" card. Each is checked
 * separately, because a reader who happens to look at only one of them still
 * has to get the whole story.
 */

const getListMock: MockFunction = getJestMockFunction();

/*
 * The arrow wrappers matter: jest.mock is hoisted above the compiled requires,
 * so the consts above are still in their temporal dead zone when the factory
 * body runs. Dereferencing lazily, at call time, is what works.
 */
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return {
          toString: (): string => {
            return PROJECT_ID;
          },
        };
      },
    },
  };
});

/*
 * react-big-calendar is replaced by a list that draws each block as the page
 * does (renderEventContent) and exposes the FULL event objects beside it. The
 * visual cues under test - the accent stripe colour and the override class
 * name - never reach the DOM as text, so a mock that rendered titles alone
 * could not tell a block that carries them from one that does not, which is
 * exactly the regression this file exists to catch.
 */
/*
 * A Pill's hover tip (the override's scope) is drawn as its title here, so
 * the scope's detail can be read without hovering.
 */
jest.mock("../../../UI/Components/Tooltip/Tooltip", () => {
  const ReactInFactory: typeof React = jest.requireActual(
    "react",
  ) as typeof React;

  return {
    __esModule: true,
    default: (props: {
      text?: string;
      children: React.ReactElement;
    }): React.ReactElement => {
      return ReactInFactory.cloneElement(props.children, {
        title: props.text,
      } as Record<string, unknown>);
    },
  };
});

jest.mock("../../../UI/Components/Calendar/Calendar", () => {
  return {
    __esModule: true,
    default: (props: any) => {
      return (
        <ul data-testid="calendar-events">
          {(props.events || []).map((event: any, index: number) => {
            return (
              <li
                key={index}
                data-testid="calendar-event"
                data-event-class={event.className || ""}
                data-event-color={event.color || ""}
                data-event-text={event.textColor || ""}
                data-event-accent={event.accentColor || ""}
                data-event-desc={event.desc || ""}
              >
                {props.renderEventContent
                  ? props.renderEventContent(event)
                  : event.title}
              </li>
            );
          })}
        </ul>
      );
    },
    DefaultCalendarView: {
      Month: "month",
      Week: "week",
      Day: "day",
      Agenda: "agenda",
    },
  };
});

import LayersPreview from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayersPreview";
import PersonColors, {
  ON_CALL_PERSON_COLORS,
  PersonColor,
  getOverridePeople,
  getSchedulePeople,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerUserColors";
import { OVERRIDE_EVENT_CLASS_NAME } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/OverridePresentation";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRuleSchedule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "../../../Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import User from "../../../Models/DatabaseModels/User";
import EqualToOrNull from "../../../Types/BaseDatabase/EqualToOrNull";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import ObjectID from "../../../Types/ObjectID";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import { RGB } from "../../../Types/Color";
import { rgbToHex } from "../../../UI/Components/ColorPicker/ColorValue";
import { getContrastRatio, parseColor } from "../../../Utils/ColorContrast";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const SCHEDULE_ID: string = "22222222-2222-4222-8222-222222222222";
const LAYER_ID: string = "33333333-3333-4333-8333-333333333333";
const POLICY_ID: string = "44444444-4444-4444-8444-444444444444";

const POLICY_NAME: string = "Database On-Call";

const USER_A_ID: string = "aaaaaaaa-1111-4111-8111-111111111111";
const USER_B_ID: string = "bbbbbbbb-2222-4222-8222-222222222222";

const USER_A_NAME: string = "Alice Scheduled";
const USER_B_NAME: string = "Bob Covering";

const TIMEOUT_MS: number = 10000;

function objectId(id: string): ObjectID {
  return new ObjectID(id);
}

function makeUser(id: string, name: string): User {
  const user: User = new User();
  user.id = objectId(id);
  user.name = name as any;
  user.email = `${id}@example.com` as any;
  return user;
}

/*
 * One 24/7 layer, rotating daily, started well in the past, with exactly one
 * user assigned - so "who is on call right now" has a single correct answer no
 * matter when the suite runs, and any second name on the screen can only have
 * come from an override.
 */
function makeLayer(): OnCallDutyPolicyScheduleLayer {
  const layer: OnCallDutyPolicyScheduleLayer =
    new OnCallDutyPolicyScheduleLayer();
  layer.id = objectId(LAYER_ID);
  layer.projectId = objectId(PROJECT_ID);
  layer.onCallDutyPolicyScheduleId = objectId(SCHEDULE_ID);
  layer.order = 1;
  layer.name = "Primary" as any;

  const now: Date = OneUptimeDate.getCurrentDate();
  layer.startsAt = OneUptimeDate.addRemoveDays(now, -30);
  layer.handOffTime = OneUptimeDate.addRemoveDays(now, -30);

  layer.rotation = Recurring.fromJSON({
    _type: "Recurring",
    value: {
      intervalType: EventInterval.Day,
      intervalCount: { _type: "PositiveNumber", value: 1 },
    },
  } as any) as any;

  const restrictionTimes: RestrictionTimes = new RestrictionTimes();
  restrictionTimes.restictionType = RestrictionType.None;
  restrictionTimes.dayRestrictionTimes = null;
  layer.restrictionTimes = restrictionTimes as any;

  return layer;
}

function makeLayerUsers(): Dictionary<
  Array<OnCallDutyPolicyScheduleLayerUser>
> {
  const layerUser: OnCallDutyPolicyScheduleLayerUser =
    new OnCallDutyPolicyScheduleLayerUser();
  layerUser.id = objectId("66666666-6666-4666-8666-666666666666");
  layerUser.onCallDutyPolicyScheduleLayerId = objectId(LAYER_ID);
  layerUser.onCallDutyPolicyScheduleId = objectId(SCHEDULE_ID);
  layerUser.projectId = objectId(PROJECT_ID);
  layerUser.order = 1;
  layerUser.userId = objectId(USER_A_ID);
  layerUser.user = makeUser(USER_A_ID, USER_A_NAME);

  return { [LAYER_ID]: [layerUser] };
}

interface OverrideFixture {
  onCallDutyPolicyId: string | null;
  policyName?: string | undefined;
  // On the schedule itself, whichever policies use it.
  scheduleId?: string | undefined;
  startsAt: Date;
  endsAt: Date;
}

function activeOverride(data: {
  onCallDutyPolicyId: string | null;
  policyName?: string | undefined;
  scheduleId?: string | undefined;
}): OverrideFixture {
  const now: Date = OneUptimeDate.getCurrentDate();
  return {
    onCallDutyPolicyId: data.onCallDutyPolicyId,
    ...(data.policyName ? { policyName: data.policyName } : {}),
    ...(data.scheduleId ? { scheduleId: data.scheduleId } : {}),
    startsAt: OneUptimeDate.addRemoveHours(now, -1),
    endsAt: OneUptimeDate.addRemoveHours(now, 1),
  };
}

function toModel(fixture: OverrideFixture): OnCallDutyPolicyUserOverride {
  const model: OnCallDutyPolicyUserOverride =
    new OnCallDutyPolicyUserOverride();
  model.id = objectId("77777777-7777-4777-8777-777777777777");
  model.projectId = objectId(PROJECT_ID);
  model.overrideUserId = objectId(USER_A_ID);
  model.routeAlertsToUserId = objectId(USER_B_ID);
  model.startsAt = fixture.startsAt;
  model.endsAt = fixture.endsAt;
  model.onCallDutyPolicyId = fixture.onCallDutyPolicyId
    ? objectId(fixture.onCallDutyPolicyId)
    : (null as any);
  model.onCallDutyPolicyScheduleId = fixture.scheduleId
    ? objectId(fixture.scheduleId)
    : (null as any);
  model.overrideUser = makeUser(USER_A_ID, USER_A_NAME);
  model.routeAlertsToUser = makeUser(USER_B_ID, USER_B_NAME);

  if (fixture.policyName) {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    policy.id = objectId(fixture.onCallDutyPolicyId!);
    policy.name = fixture.policyName as any;
    model.onCallDutyPolicy = policy;
  }

  return model;
}

// Stands in for the server's WHERE clause on a column that names a scope.
function matchesScopeQuery(value: string | null, queryValue: unknown): boolean {
  if (queryValue instanceof IsNull) {
    return value === null;
  }
  if (queryValue instanceof EqualToOrNull) {
    return value === null || value === queryValue.toString();
  }
  return queryValue === undefined || value === String(queryValue);
}

function setupApi(options: {
  overrides: Array<OverrideFixture>;
  attachedPolicyIds: Array<string>;
}): void {
  getListMock.mockImplementation((args: any) => {
    const modelName: string = args?.modelType?.name || "";

    if (modelName === "OnCallDutyPolicyUserOverride") {
      const matched: Array<OverrideFixture> = options.overrides.filter(
        (fixture: OverrideFixture) => {
          return (
            matchesScopeQuery(
              fixture.onCallDutyPolicyId,
              args?.query?.onCallDutyPolicyId,
            ) &&
            matchesScopeQuery(
              fixture.scheduleId || null,
              args?.query?.onCallDutyPolicyScheduleId,
            )
          );
        },
      );
      return Promise.resolve({
        data: matched.map(toModel),
        count: matched.length,
        skip: 0,
        limit: matched.length,
      });
    }

    if (modelName === "OnCallDutyPolicyEscalationRuleSchedule") {
      const joins: Array<OnCallDutyPolicyEscalationRuleSchedule> =
        options.attachedPolicyIds.map((policyId: string, index: number) => {
          const join: OnCallDutyPolicyEscalationRuleSchedule =
            new OnCallDutyPolicyEscalationRuleSchedule();
          join.id = objectId(
            `8888888${index}-8888-4888-8888-888888888888`.slice(0, 36),
          );
          join.projectId = objectId(PROJECT_ID);
          join.onCallDutyPolicyScheduleId = objectId(SCHEDULE_ID);
          join.onCallDutyPolicyId = objectId(policyId);
          return join;
        });
      return Promise.resolve({
        data: joins,
        count: joins.length,
        skip: 0,
        limit: joins.length,
      });
    }

    return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
  });
}

/*
 * Everyone's colour on the preview, worked out as the page works it out: the
 * layer's people, then the substitute the override brings, kept apart from
 * the person they cover (LayerUserColors).
 */
function previewColors(): PersonColors {
  const now: Date = OneUptimeDate.getCurrentDate();

  return PersonColors.of(
    getSchedulePeople([makeLayerUsers()[LAYER_ID]!]),
  ).extend(
    getOverridePeople([
      {
        overrideUserId: USER_A_ID,
        routeAlertsToUserId: USER_B_ID,
        startsAt: now,
        endsAt: now,
      },
    ]),
  );
}

function renderPreview(): void {
  render(
    <LayersPreview
      layers={[makeLayer()]}
      allLayerUsers={makeLayerUsers()}
      timezone="UTC"
      onCallDutyPolicyScheduleId={objectId(SCHEDULE_ID)}
    />,
  );
}

// The calendar block produced by the override, once the async fetches land.
async function findOverrideEvent(): Promise<HTMLElement> {
  let found: HTMLElement | null = null;

  await waitFor(
    () => {
      const match: HTMLElement | undefined = screen
        .getAllByTestId("calendar-event")
        .find((node: HTMLElement) => {
          return (
            node.getAttribute("data-event-class") === OVERRIDE_EVENT_CLASS_NAME
          );
        });
      if (!match) {
        throw new Error("no override-marked calendar event yet");
      }
      found = match;
    },
    { timeout: TIMEOUT_MS },
  );

  return found!;
}

async function findOverridesCard(): Promise<HTMLElement> {
  return screen.findByTestId("active-overrides-card", undefined, {
    timeout: TIMEOUT_MS,
  });
}

describe("The calendar block says a shift is covered, not just who is on it", () => {
  beforeEach(() => {
    getListMock.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  test("names the substitute AND the person whose shift it was", async () => {
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const event: HTMLElement = await findOverrideEvent();

    expect(event).toHaveTextContent(`⇄ ${USER_B_NAME} for ${USER_A_NAME}`);
  });

  test("leads the label with the swap marker so it survives a narrow column", async () => {
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const event: HTMLElement = await findOverrideEvent();

    expect((event.textContent || "").trimStart().startsWith("⇄")).toBe(true);
  });

  test("carries the overridden person's colour as the block's accent stripe", async () => {
    /*
     * The stripe is the only cue that works when the column is too narrow for
     * any text at all, and the only one that says WHOSE shift this was without
     * words. It must be the OVERRIDDEN user's colour, not the substitute's -
     * the block is already painted in the substitute's.
     */
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const event: HTMLElement = await findOverrideEvent();

    expect(event.getAttribute("data-event-accent")).toBe(
      previewColors().getColor(USER_A_ID),
    );
    expect(event.getAttribute("data-event-color")).toBe(
      previewColors().getColor(USER_B_ID),
    );
    expect(event.getAttribute("data-event-accent")).not.toBe(
      event.getAttribute("data-event-color"),
    );
  });

  test("the tooltip states the swap, its window and its scope", async () => {
    setupApi({
      overrides: [
        activeOverride({
          onCallDutyPolicyId: POLICY_ID,
          policyName: POLICY_NAME,
        }),
      ],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const event: HTMLElement = await findOverrideEvent();
    const tooltip: string = event.getAttribute("data-event-desc") || "";

    expect(tooltip).toContain(`Override: ${USER_A_NAME} → ${USER_B_NAME}`);
    expect(tooltip).toContain(
      `Alerts that would page ${USER_A_NAME} go to ${USER_B_NAME}.`,
    );
    expect(tooltip).toContain("Override window:");
    expect(tooltip).toContain(POLICY_NAME);
  });

  test("an ordinary shift gets no override class, stripe or second name", async () => {
    /*
     * The other half of the contract. A marker on every block would be no
     * marker at all, so the plain segments either side of the override window
     * must stay plain.
     */
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    await findOverrideEvent();

    const plain: Array<HTMLElement> = screen
      .getAllByTestId("calendar-event")
      .filter((node: HTMLElement) => {
        return node.getAttribute("data-event-class") === "";
      });

    expect(plain.length).toBeGreaterThan(0);
    for (const node of plain) {
      expect(node.getAttribute("data-event-accent")).toBe("");
      expect([USER_A_NAME, USER_B_NAME]).toContain(node.textContent);
    }
  });

  test("a schedule with no overrides marks nothing and shows no overrides card", async () => {
    setupApi({ overrides: [], attachedPolicyIds: [POLICY_ID] });
    renderPreview();

    await waitFor(
      () => {
        expect(screen.getAllByTestId("calendar-event").length).toBeGreaterThan(
          0,
        );
      },
      { timeout: TIMEOUT_MS },
    );

    for (const node of screen.getAllByTestId("calendar-event")) {
      expect(node.getAttribute("data-event-class")).toBe("");
    }
    expect(screen.queryByTestId("active-overrides-card")).toBeNull();
    expect(screen.queryByTestId("legend-override-key")).toBeNull();
  });
});

describe("The overrides card states the substitution in full", () => {
  beforeEach(() => {
    getListMock.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  test("names both parties and labels which is which", async () => {
    /*
     * "Alice -> Bob" on its own still requires the reader to know which way an
     * override runs. Getting that backwards means calling the person who is
     * away, so both sides are labelled in words.
     */
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const card: HTMLElement = await findOverridesCard();
    const row: HTMLElement = within(card).getByTestId("active-override-row");

    expect(row.textContent).toContain(USER_A_NAME);
    expect(row.textContent).toContain("Away");
    expect(row.textContent).toContain(USER_B_NAME);
    expect(row.textContent).toContain("Covering");

    /*
     * In that order: the person away first, then the person covering - the
     * words the Add User Override form asks with ("Who is away?", "Who
     * covers?").
     */
    const text: string = row.textContent || "";

    expect(text.indexOf(USER_A_NAME)).toBeLessThan(text.indexOf("Away"));
    expect(text.indexOf("Away")).toBeLessThan(text.indexOf(USER_B_NAME));
    expect(text.indexOf(USER_B_NAME)).toBeLessThan(text.indexOf("Covering"));
  });

  test("marks an override that is running right now", async () => {
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const card: HTMLElement = await findOverridesCard();
    expect(card.textContent).toContain("In force now");
  });

  test("a GLOBAL override is labelled as reaching every policy", async () => {
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const card: HTMLElement = await findOverridesCard();
    const pill: HTMLElement = within(card).getByTestId("override-scope-pill");

    expect(pill.textContent).toBe("All policies");
    expect(pill.getAttribute("title")).toContain("every on-call policy");
  });

  test("an override ON THE SCHEDULE is labelled as this schedule's, and says it changes no other", async () => {
    setupApi({
      overrides: [
        activeOverride({ onCallDutyPolicyId: null, scheduleId: SCHEDULE_ID }),
      ],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    // It covers the shift on the calendar, and says so on the card above it.
    await findOverrideEvent();
    const card: HTMLElement = await findOverridesCard();
    const pill: HTMLElement = within(card).getByTestId("override-scope-pill");

    expect(pill.textContent).toBe("This schedule");
    expect(pill.getAttribute("title")).toContain("changes nothing else");
  });

  test("an override on ANOTHER schedule is neither listed nor applied here", async () => {
    setupApi({
      overrides: [
        activeOverride({
          onCallDutyPolicyId: null,
          scheduleId: "99999999-9999-4999-8999-999999999999",
        }),
      ],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    await waitFor(
      () => {
        expect(screen.getAllByTestId("calendar-event").length).toBeGreaterThan(
          0,
        );
      },
      { timeout: TIMEOUT_MS },
    );

    for (const node of screen.getAllByTestId("calendar-event")) {
      expect(node.getAttribute("data-event-class")).toBe("");
    }
    expect(screen.queryByTestId("active-overrides-card")).toBeNull();
  });

  test("a POLICY-SCOPED override names the policy it is limited to", async () => {
    /*
     * The distinction the reader cannot afford to miss: this substitution
     * covers alerts escalating through ONE policy. Every other policy attached
     * to this schedule still pages the person who is away.
     */
    setupApi({
      overrides: [
        activeOverride({
          onCallDutyPolicyId: POLICY_ID,
          policyName: POLICY_NAME,
        }),
      ],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const card: HTMLElement = await findOverridesCard();
    const pill: HTMLElement = within(card).getByTestId("override-scope-pill");

    expect(pill.textContent).toBe(`Only for ${POLICY_NAME}`);
  });

  test("shows the override's own window, not the shift's", async () => {
    const override: OverrideFixture = activeOverride({
      onCallDutyPolicyId: null,
    });
    setupApi({
      overrides: [override],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const card: HTMLElement = await findOverridesCard();

    /*
     * The fixture window is now-1h to now+1h, while the layer's shift is a full
     * day. Asserting on the year alone would pass for either; the hour is what
     * distinguishes them. The start is the fixture's own: reading the clock
     * again once the card is up can land in the next minute, and expect a
     * minute later than the one the card shows.
     *
     * Each moment is written the way a list of hand-offs writes it: no zone
     * (the View as row says it once) and no year while it is this year, read
     * against the fixture's own now - a start in the first hour of a year is
     * of the year before, and keeps its year.
     */
    const fixtureNow: Date = OneUptimeDate.addRemoveHours(override.startsAt, 1);

    const handOffMoment: (date: Date) => string = (date: Date): string => {
      return OneUptimeDate.getDateAsFormattedStringInTimezone({
        date,
        timezone: "UTC",
        showWeekday: true,
        hideZone: true,
        hideYear: OneUptimeDate.isSameYearInTimezone(date, fixtureNow, "UTC"),
      });
    };

    expect(card.textContent).toContain(handOffMoment(override.startsAt));
    expect(card.textContent).toContain(handOffMoment(override.endsAt));
    expect(card.textContent).not.toContain("UTC");
  });
});

describe("The legend and the on-call card carry the same story", () => {
  beforeEach(() => {
    getListMock.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  test("the legend names who the substitute is covering, not just that they are", async () => {
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const label: HTMLElement = await screen.findByTestId(
      "legend-covering-label",
      undefined,
      { timeout: TIMEOUT_MS },
    );

    expect(label.textContent).toBe(`Covering ${USER_A_NAME}`);
  });

  test("the legend explains the striped edge drawn on covered blocks", async () => {
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const key: HTMLElement = await screen.findByTestId(
      "legend-override-key",
      undefined,
      { timeout: TIMEOUT_MS },
    );

    expect(key.textContent).toContain("Covered by an override");
    expect(key.getAttribute("title")).toContain("overridden");
  });

  test("'on call right now' says the person is there via an override, and whose shift it was", async () => {
    setupApi({
      overrides: [
        activeOverride({
          onCallDutyPolicyId: POLICY_ID,
          policyName: POLICY_NAME,
        }),
      ],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    const strip: HTMLElement = await screen.findByTestId(
      "on-call-now-override",
      undefined,
      { timeout: TIMEOUT_MS },
    );

    expect(strip.textContent).toContain("Override");
    expect(strip.textContent).toContain(`Covering for ${USER_A_NAME}`);
    expect(strip.textContent).toContain(`Only for ${POLICY_NAME}`);
    expect(strip.textContent).toContain("Override runs");
  });

  test("an un-overridden schedule shows no override strip on the on-call card", async () => {
    setupApi({ overrides: [], attachedPolicyIds: [POLICY_ID] });
    renderPreview();

    await waitFor(
      () => {
        expect(screen.getAllByTestId("calendar-event").length).toBeGreaterThan(
          0,
        );
      },
      { timeout: TIMEOUT_MS },
    );

    expect(screen.queryByTestId("on-call-now-override")).toBeNull();
    expect(screen.queryByTestId("legend-covering-label")).toBeNull();
  });
});

/*
 * The final schedule draws each person in one colour everywhere on it - their
 * calendar blocks, the stripe on a block they are away from, their legend dot
 * and their avatar on the "on call right now" card - from the on-call
 * screens' eight colours, with the words on a block in that colour's ink
 * (LayerUserColors).
 */
describe("The final schedule draws each person in their palette colour", () => {
  const PALETTE: Array<string> = ON_CALL_PERSON_COLORS.map(
    (entry: PersonColor): string => {
      return entry.color;
    },
  );

  // A colour as the DOM reports it ("rgb(13, 148, 136)") as lowercase hex.
  const toHex: (cssColor: string) => string = (cssColor: string): string => {
    const rgb: RGB | null = parseColor(cssColor);

    if (!rgb) {
      throw new Error(`Not a colour: "${cssColor}"`);
    }

    return rgbToHex(rgb);
  };

  beforeEach(() => {
    getListMock.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  test("the two people of the override are two different palette colours", () => {
    expect(PALETTE).toContain(previewColors().getColor(USER_A_ID));
    expect(PALETTE).toContain(previewColors().getColor(USER_B_ID));
    expect(previewColors().getColor(USER_A_ID)).not.toBe(
      previewColors().getColor(USER_B_ID),
    );
  });

  test("every block is its person's palette colour, and a covered block's stripe the colour of the person away", async () => {
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    await findOverrideEvent();

    const events: Array<HTMLElement> = screen.getAllByTestId("calendar-event");

    expect(events.length).toBeGreaterThan(1);

    for (const event of events) {
      const color: string = event.getAttribute("data-event-color") || "";
      const isOverride: boolean =
        event.getAttribute("data-event-class") === OVERRIDE_EVENT_CLASS_NAME;

      expect(PALETTE).toContain(color);
      // Alice's own shifts in her colour; the covered one in Bob's.
      expect(color).toBe(
        previewColors().getColor(isOverride ? USER_B_ID : USER_A_ID),
      );

      if (isOverride) {
        expect(event.getAttribute("data-event-accent")).toBe(
          previewColors().getColor(USER_A_ID),
        );
      }
    }
  });

  test("every block writes its words in its person's ink, 4.5:1 or more on their colour", async () => {
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    await findOverrideEvent();

    const events: Array<HTMLElement> = screen.getAllByTestId("calendar-event");

    for (const event of events) {
      const isOverride: boolean =
        event.getAttribute("data-event-class") === OVERRIDE_EVENT_CLASS_NAME;
      const color: string = event.getAttribute("data-event-color") || "";
      const ink: string = event.getAttribute("data-event-text") || "";

      expect(ink).toBe(
        previewColors().getInk(isOverride ? USER_B_ID : USER_A_ID),
      );
      expect(
        getContrastRatio(parseColor(color)!, parseColor(ink)!),
      ).toBeGreaterThanOrEqual(4.5);
    }
  });

  test("each legend dot is that person's colour, the same as on their blocks", async () => {
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    await screen.findByTestId("legend-covering-label", undefined, {
      timeout: TIMEOUT_MS,
    });

    for (const userId of [USER_A_ID, USER_B_ID]) {
      // Each legend entry carries the person's email as its title.
      const entry: HTMLElement | null = document.querySelector(
        `[title="${userId}@example.com"]`,
      );

      expect(entry).not.toBeNull();

      const dot: HTMLElement = entry!.querySelector(
        "span[style]",
      ) as HTMLElement;

      expect(toHex(dot.style.backgroundColor)).toBe(
        previewColors().getColor(userId),
      );
    }
  });

  test("the 'on call right now' avatar is the substitute's colour, with initials in its ink", async () => {
    setupApi({
      overrides: [activeOverride({ onCallDutyPolicyId: null })],
      attachedPolicyIds: [POLICY_ID],
    });
    renderPreview();

    await screen.findByTestId("on-call-now-override", undefined, {
      timeout: TIMEOUT_MS,
    });

    // "Bob Covering" -> "BC", the substitute on call now.
    const avatars: Array<HTMLElement> = screen.getAllByText("BC", {
      exact: true,
    });

    expect(avatars.length).toBeGreaterThan(0);

    for (const avatar of avatars) {
      expect(toHex(avatar.style.backgroundColor)).toBe(
        previewColors().getColor(USER_B_ID),
      );
      expect(toHex(avatar.style.color)).toBe(previewColors().getInk(USER_B_ID));
    }
  });
});
