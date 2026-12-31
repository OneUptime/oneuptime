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
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * https://github.com/OneUptime/oneuptime/issues/3411
 *
 * The schedule preview (the "Final schedule" calendar and the "On call right
 * now" card above it) is the screen an on-call engineer opens to answer "who is
 * covering?". Alert routing answers the same question through
 * OnCallDutyPolicyEscalationRuleService -> getCurrentUserIdInSchedule, which is
 * handed the escalating policy's id and therefore applies BOTH global and
 * policy-scoped user overrides.
 *
 * The preview used to hard-code `onCallDutyPolicyId: IsNull()` on its override
 * fetch, so an override created from the on-call policy's own "User Overrides"
 * tab - the obvious place to add a shift override, and the one that stamps
 * onCallDutyPolicyId - never reached the calendar. The page then contradicted
 * itself: the banner at the top of the same screen reads the persisted roster,
 * which the server resolves in the single attached policy's context and which
 * therefore DID show the substitute, while the calendar underneath kept showing
 * the original user.
 *
 * These tests drive the real component with a mocked ModelAPI that filters the
 * override list exactly the way the server's query would, so an assertion here
 * fails if the component stops asking for the right rows OR stops passing the
 * policy context into UserOverrideUtil - the two independent halves of the bug.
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
 * react-big-calendar renders a grid that is awkward to assert against and slow
 * to mount. What matters here is the event list the preview hands it, so the
 * calendar is replaced by a plain list of what the preview draws in each
 * block. The substitution is visible in the DOM either way, so a regression
 * that stops relabelling events still fails.
 */
jest.mock("../../../UI/Components/Calendar/Calendar", () => {
  return {
    __esModule: true,
    default: (props: any) => {
      return (
        <ul data-testid="calendar-events">
          {(props.events || []).map((event: any, index: number) => {
            return (
              <li key={index} data-testid="calendar-event">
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
import ProjectMembershipLoader, {
  ProjectMembershipAnswer,
  ProjectMembershipStatus,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectMembershipLoader";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRuleSchedule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "../../../Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import User from "../../../Models/DatabaseModels/User";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import EqualToOrNull from "../../../Types/BaseDatabase/EqualToOrNull";
import Dictionary from "../../../Types/Dictionary";
import OneUptimeDate from "../../../Types/Date";
import Timezone from "../../../Types/Timezone";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import ObjectID from "../../../Types/ObjectID";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const SCHEDULE_ID: string = "22222222-2222-4222-8222-222222222222";
const LAYER_ID: string = "33333333-3333-4333-8333-333333333333";
const POLICY_ID: string = "44444444-4444-4444-8444-444444444444";
const OTHER_POLICY_ID: string = "55555555-5555-4555-8555-555555555555";

const USER_A_ID: string = "aaaaaaaa-1111-4111-8111-111111111111";
const USER_B_ID: string = "bbbbbbbb-2222-4222-8222-222222222222";
const USER_C_ID: string = "cccccccc-3333-4333-8333-333333333333";

const USER_A_NAME: string = "Alice Scheduled";
const USER_B_NAME: string = "Bob Covering";
const USER_C_NAME: string = "Carol Elsewhere";

const objectId: (id: string) => ObjectID = (id: string): ObjectID => {
  return new ObjectID(id);
};

function makeUser(id: string, name: string): User {
  const user: User = new User();
  user.id = objectId(id);
  user.name = name as any;
  user.email = `${id}@example.com` as any;
  return user;
}

/*
 * A single 24/7 layer that started well in the past and rotates daily, so
 * exactly one user - the only one assigned - is on call at "now" no matter when
 * the suite runs. That makes "who does the preview show right now" a question
 * with one correct answer, which is the whole point.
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
  overrideUserId: string;
  routeAlertsToUserId: string;
  routeAlertsToUserName: string;
  onCallDutyPolicyId: string | null;
  startsAt: Date;
  endsAt: Date;
}

function activeOverride(
  onCallDutyPolicyId: string | null,
  routeAlertsToUserId: string = USER_B_ID,
  routeAlertsToUserName: string = USER_B_NAME,
): OverrideFixture {
  const now: Date = OneUptimeDate.getCurrentDate();
  return {
    overrideUserId: USER_A_ID,
    routeAlertsToUserId,
    routeAlertsToUserName,
    onCallDutyPolicyId,
    startsAt: OneUptimeDate.addRemoveHours(now, -1),
    endsAt: OneUptimeDate.addRemoveHours(now, 1),
  };
}

function toModel(fixture: OverrideFixture): OnCallDutyPolicyUserOverride {
  const model: OnCallDutyPolicyUserOverride =
    new OnCallDutyPolicyUserOverride();
  model.id = objectId("77777777-7777-4777-8777-777777777777");
  model.projectId = objectId(PROJECT_ID);
  model.overrideUserId = objectId(fixture.overrideUserId);
  model.routeAlertsToUserId = objectId(fixture.routeAlertsToUserId);
  model.startsAt = fixture.startsAt;
  model.endsAt = fixture.endsAt;
  model.onCallDutyPolicyId = fixture.onCallDutyPolicyId
    ? objectId(fixture.onCallDutyPolicyId)
    : (null as any);
  model.overrideUser = makeUser(fixture.overrideUserId, USER_A_NAME);
  model.routeAlertsToUser = makeUser(
    fixture.routeAlertsToUserId,
    fixture.routeAlertsToUserName,
  );
  return model;
}

/*
 * Stands in for the server's WHERE clause on onCallDutyPolicyId. Without this
 * the mock would hand back every override regardless of what the component
 * asked for, and the test could not tell a component that asks for the right
 * rows apart from one that asks for the wrong rows and gets lucky.
 */
function matchesPolicyQuery(
  fixture: OverrideFixture,
  queryValue: unknown,
): boolean {
  if (queryValue instanceof IsNull) {
    return fixture.onCallDutyPolicyId === null;
  }

  if (queryValue instanceof EqualToOrNull) {
    return (
      fixture.onCallDutyPolicyId === null ||
      fixture.onCallDutyPolicyId === queryValue.toString()
    );
  }

  if (queryValue === undefined || queryValue === null) {
    // No filter at all - the server would return every row in the project.
    return true;
  }

  return fixture.onCallDutyPolicyId === String(queryValue);
}

interface ScenarioOptions {
  overrides: Array<OverrideFixture>;
  attachedPolicyIds: Array<string>;
  // Policies of attachedPolicyIds that are archived: they page nobody.
  archivedPolicyIds?: Array<string>;
  // Policies of attachedPolicyIds that page the next person in the rotation.
  nextInRotationPolicyIds?: Array<string>;
}

function setupApi(options: ScenarioOptions): void {
  getListMock.mockImplementation((args: any) => {
    const modelName: string = args?.modelType?.name || "";

    if (modelName === "OnCallDutyPolicyUserOverride") {
      const matched: Array<OverrideFixture> = options.overrides.filter(
        (fixture: OverrideFixture) => {
          return matchesPolicyQuery(fixture, args?.query?.onCallDutyPolicyId);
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
          join.pageNextInRotation =
            options.nextInRotationPolicyIds?.includes(policyId) || false;
          if (args?.select?.onCallDutyPolicy?.isArchived) {
            const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
            policy.id = objectId(policyId);
            policy.isArchived =
              options.archivedPolicyIds?.includes(policyId) || false;
            join.onCallDutyPolicy = policy;
          }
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

/*
 * The "On call right now" hero card. Reading the name out of that specific card
 * (rather than out of the whole document) is what makes the assertion about the
 * question the user asked - "who is covering right now" - and not about whether
 * a name appears anywhere on a screen that also lists a whole week of shifts.
 */
async function getOnCallNowCard(): Promise<HTMLElement> {
  const heading: HTMLElement = await screen.findByText(/On call right now/i);
  const card: HTMLElement | null = heading.closest("div.rounded-xl");
  if (!card) {
    throw new Error("Could not find the 'On call right now' card");
  }
  return card as HTMLElement;
}

async function getOnCallNowText(): Promise<string> {
  return (await getOnCallNowCard()).textContent || "";
}

/*
 * The card names the person on call AND, when they are a substitute, the person
 * they are covering - so "which name is in this card" no longer distinguishes
 * the two. This reads the headline name only: the one the card asserts is on
 * call right now, as opposed to the one named inside the override strip.
 */
async function getOnCallNowHeadlineName(): Promise<string> {
  const card: HTMLElement = await getOnCallNowCard();
  const headline: HTMLElement | null = card.querySelector(
    "div.text-base.font-semibold",
  );
  if (!headline) {
    throw new Error("Could not find the on-call name in the card");
  }
  return headline.textContent || "";
}

describe("Schedule preview reflects the overrides that alert routing applies (issue #3411)", () => {
  beforeEach(() => {
    getListMock.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  test("a POLICY-SCOPED override is shown when the schedule is attached to exactly one policy", async () => {
    setupApi({
      overrides: [activeOverride(POLICY_ID)],
      attachedPolicyIds: [POLICY_ID],
    });

    renderPreview();

    await waitFor(
      async () => {
        expect(await getOnCallNowText()).toContain(USER_B_NAME);
      },
      { timeout: 10000 },
    );

    /*
     * The overridden user must not be presented as the person on call - that
     * was the original bug. They ARE named in the card, but only inside the
     * override strip that explains whose shift this was; naming them there is
     * the point of that strip.
     */
    expect(await getOnCallNowHeadlineName()).toBe(USER_B_NAME);
    expect(await getOnCallNowText()).toContain(`Covering for ${USER_A_NAME}`);
  });

  test("the calendar grid relabels the overridden window to the substitute", async () => {
    setupApi({
      overrides: [activeOverride(POLICY_ID)],
      attachedPolicyIds: [POLICY_ID],
    });

    renderPreview();

    /*
     * A longer budget than the 1s default on purpose. The grid is painted from a
     * useEffect, so it lands one commit after the summary (a useMemo) - plus two
     * awaited round trips before that, for the policy context and the overrides.
     */
    await waitFor(
      () => {
        const titles: Array<string> = screen
          .getAllByTestId("calendar-event")
          .map((node: HTMLElement) => {
            return node.textContent || "";
          });

        expect(
          titles.some((title: string) => {
            return (
              title.includes(USER_B_NAME) &&
              title.includes(`for ${USER_A_NAME}`)
            );
          }),
        ).toBe(true);
      },
      { timeout: 10000 },
    );
  });

  test("a GLOBAL override is still shown (the behaviour that already worked must not regress)", async () => {
    setupApi({
      overrides: [activeOverride(null)],
      attachedPolicyIds: [POLICY_ID],
    });

    renderPreview();

    await waitFor(
      async () => {
        expect(await getOnCallNowText()).toContain(USER_B_NAME);
      },
      { timeout: 10000 },
    );
  });

  test("an override scoped to a DIFFERENT policy is not shown", async () => {
    setupApi({
      overrides: [activeOverride(OTHER_POLICY_ID, USER_C_ID, USER_C_NAME)],
      attachedPolicyIds: [POLICY_ID],
    });

    renderPreview();

    await waitFor(
      async () => {
        expect(await getOnCallNowText()).toContain(USER_A_NAME);
      },
      { timeout: 10000 },
    );

    expect(await getOnCallNowText()).not.toContain(USER_C_NAME);
  });

  test("with the schedule attached to TWO policies only global overrides apply, matching the persisted roster", async () => {
    setupApi({
      overrides: [activeOverride(POLICY_ID, USER_C_ID, USER_C_NAME)],
      attachedPolicyIds: [POLICY_ID, OTHER_POLICY_ID],
    });

    renderPreview();

    await waitFor(
      async () => {
        expect(await getOnCallNowText()).toContain(USER_A_NAME);
      },
      { timeout: 10000 },
    );

    expect(await getOnCallNowText()).not.toContain(USER_C_NAME);
  });

  test("an ARCHIVED policy pages nobody: the override of the one policy in service beside it is shown", async () => {
    setupApi({
      overrides: [activeOverride(POLICY_ID)],
      attachedPolicyIds: [POLICY_ID, OTHER_POLICY_ID],
      archivedPolicyIds: [OTHER_POLICY_ID],
    });

    renderPreview();

    await waitFor(
      async () => {
        expect(await getOnCallNowText()).toContain(USER_B_NAME);
      },
      { timeout: 10000 },
    );
  });

  test("a policy that pages only the NEXT person in the rotation does not count either", async () => {
    setupApi({
      overrides: [activeOverride(POLICY_ID)],
      attachedPolicyIds: [POLICY_ID, OTHER_POLICY_ID],
      nextInRotationPolicyIds: [OTHER_POLICY_ID],
    });

    renderPreview();

    await waitFor(
      async () => {
        expect(await getOnCallNowText()).toContain(USER_B_NAME);
      },
      { timeout: 10000 },
    );
  });
});

/*
 * An override may name a cover who is not a member of the project: only
 * invited to it, or gone from it. Nothing pages them, so a page goes to the
 * person away, and the preview shows who is paged (#22214).
 */
describe("A cover who is not a member of the project takes no shift", () => {
  const USER_D_ID: string = "dddddddd-4444-4444-8444-444444444444";
  const USER_D_NAME: string = "Dan Everywhere";

  beforeEach(() => {
    getListMock.mockReset();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  function hoursFromNow(hours: number): Date {
    return OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), hours);
  }

  /*
   * What the calendar says once it has drawn the overrides, with Bob's
   * membership as given and everybody else a member. Carol covered for Alice
   * earlier today: the calendar has drawn the overrides when it names Carol.
   */
  async function getCalendarNames(
    membershipOfBob: ProjectMembershipAnswer,
    overrides: Array<OverrideFixture>,
  ): Promise<string> {
    jest
      .spyOn(ProjectMembershipLoader, "getMembership")
      .mockImplementation(
        (data: {
          userId: ObjectID | string | null | undefined;
        }): Promise<ProjectMembershipAnswer> => {
          return Promise.resolve(
            data.userId?.toString() === USER_B_ID
              ? membershipOfBob
              : ProjectMembershipStatus.Member,
          );
        },
      );
    setupApi({
      overrides: [
        ...overrides,
        {
          ...activeOverride(POLICY_ID, USER_C_ID, USER_C_NAME),
          startsAt: hoursFromNow(-9),
          endsAt: hoursFromNow(-7),
        },
      ],
      attachedPolicyIds: [POLICY_ID],
    });

    renderPreview();

    const getNames: () => string = (): string => {
      return screen
        .getAllByTestId("calendar-event")
        .map((node: HTMLElement) => {
          return node.textContent || "";
        })
        .join("\n");
    };

    await waitFor(
      () => {
        expect(getNames()).toContain(USER_C_NAME);
      },
      { timeout: 10000 },
    );

    return getNames();
  }

  test.each([
    [ProjectMembershipStatus.Invited, "Invitation not accepted yet"],
    [ProjectMembershipStatus.NotMember, "No longer a member"],
  ])(
    "%s: the person away is on call, and the override says why",
    async (membership: ProjectMembershipStatus, caption: string) => {
      const names: string = await getCalendarNames(membership, [
        activeOverride(POLICY_ID),
      ]);

      expect(names).toContain(USER_A_NAME);
      expect(names).not.toContain(USER_B_NAME);
      expect(await getOnCallNowHeadlineName()).toBe(USER_A_NAME);
      expect(await getOnCallNowText()).not.toContain(USER_B_NAME);
      expect(screen.getByTestId("final-schedule-legend")).not.toHaveTextContent(
        USER_B_NAME,
      );

      const row: HTMLElement = screen.getByTestId("active-override-row");
      expect(row).toHaveTextContent(USER_B_NAME);
      await waitFor(() => {
        expect(
          within(row).getByTestId("active-override-cover-caption"),
        ).toHaveTextContent(caption);
      });
    },
  );

  test.each([
    ["a member", ProjectMembershipStatus.Member],
    ["somebody whose membership the reader may not see", null],
  ])(
    "%s covers, as the override says",
    async (_label: string, membership: ProjectMembershipAnswer) => {
      const names: string = await getCalendarNames(membership, [
        activeOverride(POLICY_ID),
      ]);

      expect(names).toContain(USER_B_NAME);
      expect(await getOnCallNowHeadlineName()).toBe(USER_B_NAME);
      expect(
        screen.getByTestId("active-override-cover-caption"),
      ).toHaveTextContent("Covering");
      expect(screen.getByTestId("final-schedule-legend")).toHaveTextContent(
        USER_B_NAME,
      );
    },
  );

  test("a wider override that names a member takes the shift", async () => {
    const names: string = await getCalendarNames(
      ProjectMembershipStatus.Invited,
      [activeOverride(POLICY_ID), activeOverride(null, USER_D_ID, USER_D_NAME)],
    );

    expect(names).toContain(USER_D_NAME);
    expect(names).not.toContain(USER_B_NAME);
    expect(await getOnCallNowHeadlineName()).toBe(USER_D_NAME);
  });

  test("whoever left after they covered did cover; whoever never joined did not", async () => {
    const ended: OverrideFixture = {
      ...activeOverride(POLICY_ID),
      startsAt: hoursFromNow(-3),
      endsAt: hoursFromNow(-1),
    };

    expect(
      await getCalendarNames(ProjectMembershipStatus.NotMember, [ended]),
    ).toContain(USER_B_NAME);
    cleanup();

    expect(
      await getCalendarNames(ProjectMembershipStatus.Invited, [ended]),
    ).not.toContain(USER_B_NAME);
  });
});

/*
 * The "View as" note under the preview's timezone bubble. A schedule's zone
 * is stored as it was saved, so an old schedule can still hold a legacy name
 * ("US/Pacific"), while the bubble and the picker speak only current names
 * ("America/Los_Angeles"). The note must speak the same names as the bubble,
 * and must compare zones by what they are, not how they are spelled: a
 * "US/Pacific" schedule viewed as America/Los_Angeles is being viewed in its
 * own zone, not in some other zone "for reference only".
 */
describe("The preview's 'View as' note names zones in their current names", () => {
  const VIEW_NOTE_PATTERN: RegExp = /^(Times below are shown|Viewing in)/;

  function renderPreviewIn(timezone: string | undefined): void {
    render(
      <LayersPreview
        layers={[makeLayer()]}
        allLayerUsers={makeLayerUsers()}
        timezone={timezone}
        onCallDutyPolicyScheduleId={objectId(SCHEDULE_ID)}
      />,
    );
  }

  // Lets the preview's fetches land, so no state update outlives the test.
  async function waitForPreviewToSettle(): Promise<void> {
    await waitFor(
      async () => {
        expect(await getOnCallNowText()).toContain(USER_A_NAME);
      },
      { timeout: 10000 },
    );
  }

  function getViewNote(): string {
    const note: HTMLElement | undefined = Array.from(
      document.querySelectorAll<HTMLElement>("p"),
    ).find((paragraph: HTMLElement): boolean => {
      return VIEW_NOTE_PATTERN.test(paragraph.textContent || "");
    });

    if (!note) {
      throw new Error("Could not find the 'View as' note");
    }

    return note.textContent || "";
  }

  function getViewAsBubbleText(): string {
    return screen.getByTestId("view-as-timezone-button").textContent || "";
  }

  function ownZoneNote(zone: string): string {
    return `Times below are shown in the schedule's timezone (${zone}) — the zone people are actually paged in.`;
  }

  function otherZoneNote(viewZone: string, scheduleZone: string): string {
    return `Viewing in ${viewZone}. This schedule is configured and paged in ${scheduleZone}, so the times below are for your reference only.`;
  }

  // Opens "View as", finds a zone by search, checks it is the one picked, and applies it.
  function viewAs(searchText: string, expectedZone: string): void {
    fireEvent.click(screen.getByTestId("view-as-timezone-button"));

    const modal: HTMLElement = screen.getByTestId("modal");
    const input: HTMLElement = within(modal).getByRole("combobox");

    fireEvent.change(input, { target: { value: searchText } });
    fireEvent.keyDown(input, { key: "Enter", code: "Enter" });

    expect(
      modal.querySelector<HTMLElement>(".ou-select__single-value")?.textContent,
    ).toBe(
      OneUptimeDate.getGmtOffsetFriendlyStringByTimezone(
        expectedZone as Timezone,
      ),
    );

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
  }

  function applyViewAsUnchanged(): void {
    fireEvent.click(screen.getByTestId("view-as-timezone-button"));
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
  }

  beforeEach(() => {
    getListMock.mockReset();
    setupApi({ overrides: [], attachedPolicyIds: [POLICY_ID] });
  });

  afterEach(() => {
    cleanup();
  });

  test("a schedule stored under a current name is described as before", async () => {
    renderPreviewIn("UTC");
    await waitForPreviewToSettle();

    expect(getViewNote()).toBe(ownZoneNote("UTC"));

    viewAs("tokyo", "Asia/Tokyo");

    expect(getViewNote()).toBe(otherZoneNote("Asia/Tokyo", "UTC"));
  });

  test("a schedule stored as US/Pacific is named America/Los_Angeles, and viewed in its own zone", async () => {
    renderPreviewIn("US/Pacific");
    await waitForPreviewToSettle();

    expect(getViewAsBubbleText()).toBe("America/Los_Angeles");
    expect(getViewNote()).toBe(ownZoneNote("America/Los_Angeles"));
    expect(getViewNote()).not.toContain("US/Pacific");

    // Applying "View as" without choosing another zone changes nothing.
    applyViewAsUnchanged();

    expect(getViewAsBubbleText()).toBe("America/Los_Angeles");
    expect(getViewNote()).toBe(ownZoneNote("America/Los_Angeles"));
  });

  test("viewed in another zone, both zones are named in their current names", async () => {
    renderPreviewIn("US/Pacific");
    await waitForPreviewToSettle();

    viewAs("tokyo", "Asia/Tokyo");

    expect(getViewAsBubbleText()).toBe("Asia/Tokyo");
    expect(getViewNote()).toBe(
      otherZoneNote("Asia/Tokyo", "America/Los_Angeles"),
    );
    expect(getViewNote()).not.toContain("US/Pacific");
  });

  test("switching back to the schedule's clock under its current name is its own zone again", async () => {
    /*
     * The picker hands back "America/Los_Angeles" here — it is a change from
     * Asia/Tokyo — while the schedule still holds "US/Pacific". Compared as
     * spelled, the note would claim the viewer is in a different zone from
     * the one the schedule pages in.
     */
    renderPreviewIn("US/Pacific");
    await waitForPreviewToSettle();

    viewAs("tokyo", "Asia/Tokyo");
    viewAs("los_angeles", "America/Los_Angeles");

    expect(getViewNote()).toBe(ownZoneNote("America/Los_Angeles"));

    // Found by the legacy spelling it was stored under, it is the same zone.
    viewAs("tokyo", "Asia/Tokyo");
    viewAs("US/Pacific", "America/Los_Angeles");

    expect(getViewNote()).toBe(ownZoneNote("America/Los_Angeles"));
  });

  test("a mis-cased legacy name is named and compared as its current name", async () => {
    renderPreviewIn("asia/calcutta");
    await waitForPreviewToSettle();

    expect(getViewAsBubbleText()).toBe("Asia/Kolkata");
    expect(getViewNote()).toBe(ownZoneNote("Asia/Kolkata"));

    viewAs("Japan", "Asia/Tokyo");
    expect(getViewNote()).toBe(otherZoneNote("Asia/Tokyo", "Asia/Kolkata"));

    viewAs("Calcutta", "Asia/Kolkata");
    expect(getViewNote()).toBe(ownZoneNote("Asia/Kolkata"));
  });

  test("a schedule without a timezone names the viewer's zone in its current name", async () => {
    /*
     * The viewer's own zone seeds "View as". A profile saved as
     * "Asia/Calcutta" is read as Asia/Kolkata, and the note says so.
     */
    OneUptimeDate.setUserTimezone("Asia/Calcutta" as Timezone);

    try {
      renderPreviewIn(undefined);
      await waitForPreviewToSettle();

      expect(getViewAsBubbleText()).toBe("Asia/Kolkata");
      expect(getViewNote()).toBe(
        "Viewing in Asia/Kolkata. This schedule has no timezone set, so it is paged in UTC.",
      );

      viewAs("US/Eastern", "America/New_York");

      expect(getViewNote()).toBe(
        "Viewing in America/New_York. This schedule has no timezone set, so it is paged in UTC.",
      );
    } finally {
      OneUptimeDate.setUserTimezone(null);
    }
  });
});
