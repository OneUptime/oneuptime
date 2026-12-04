import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE LAYERS PAGE READS A SCHEDULE AS IT IS MEANT TO BE COVERED (#12654).
 *
 * The page says, above its layers, how much of the next three months
 * somebody is on call - "90 coverage gaps in the next 3 months. Someone is
 * on call for 4% of that window. During the rest, alerts routed to this
 * schedule will notify no one." For an office-hours schedule that was every
 * evening and weekend, said as if each were a mistake.
 *
 * A schedule that covers only its layers' active hours is read against
 * them, as the layers on the page have them - before they are saved: with
 * no gap inside them the page says nothing, and a gap inside them is said
 * as a share of the on-call hours. A schedule around the clock is read as
 * before, and when some of its gaps are outside its layers' active hours
 * the warning says once, with a link to the switch, how to cover only those.
 *
 * The real Layers page, with only the network and the calendar grid
 * stubbed, at the moment the test runs: each layer active an hour a day,
 * starting two or three hours from now, in UTC.
 */

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return ["ProjectAdmin"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: ["ProjectAdmin"] };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      isLoggedIn: (): boolean => {
        return true;
      },
      getUserId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "0d760000-0000-4000-8000-0000000000a1";
          },
        };
      },
      getProfilePictureRoute: (): string => {
        return "/picture";
      },
    },
  };
});

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      getItem: (...args: Array<any>) => {
        return getItemMock(...args);
      },
      count: async (): Promise<number> => {
        return 0;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "0d760000-0000-4000-8000-000000000001";
          },
        };
      },
      getCurrentProject: (): null => {
        return null;
      },
      getCurrentPlan: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Components/Calendar/Calendar", () => {
  return {
    __esModule: true,
    default: () => {
      return <div data-testid="calendar" />;
    },
    DefaultCalendarView: {
      Month: "month",
      Week: "week",
      Day: "day",
      Agenda: "agenda",
    },
  };
});

import Layers from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/Layers";
import { OFF_HOURS_NOW_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/FinalScheduleSummary";
import {
  SCHEDULE_ON_CALL_HOURS_PLACE,
  SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID,
  ScheduleOnCallHoursCopy,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/ScheduleOnCallHoursCopy";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "../../../Models/DatabaseModels/User";
import OneUptimeDate from "../../../Types/Date";
import Email from "../../../Types/Email";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import { JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import Timezone from "../../../Types/Timezone";
import LeaveGuard from "../../../UI/Utils/LeaveGuard";
import { dailyRestriction } from "../../Types/OnCallDutyPolicy/CalendarFeedTestFixtures";

jest.setTimeout(60000);

const PROJECT_ID: string = "0d760000-0000-4000-8000-000000000001";
const SCHEDULE_ID: string = "0d760000-0000-4000-8000-000000000002";
const FIRST: string = "0d760000-0000-4000-8000-000000000003";
const SECOND: string = "0d760000-0000-4000-8000-000000000004";
const ALICE: string = "0d760000-0000-4000-8000-0000000000a1";

interface StoredLayer {
  id: string;
  name: string;
  order: number;
  userId: string | null;
  // Its active hour, "HH:mm" to "HH:mm" in UTC; around the clock without.
  activeHour?: { start: string; end: string } | undefined;
}

let stored: Array<StoredLayer> = [];
let coversOnlyActiveHours: boolean = false;

function list(data: Array<unknown>): JSONObject {
  return { data, count: data.length, skip: 0, limit: 50 } as JSONObject;
}

/*
 * The hours from two or three hours from now, in UTC: never now, and never
 * across midnight.
 */
function hoursAhead(): Array<{ start: string; end: string }> {
  let first: number = (OneUptimeDate.getCurrentDate().getUTCHours() + 2) % 24;

  if (first >= 22) {
    first = 0;
  }

  const pad: (value: number) => string = (value: number): string => {
    return String(value).padStart(2, "0");
  };

  return [first, first + 1].map((hour: number) => {
    return { start: `${pad(hour)}:00`, end: `${pad(hour + 1)}:00` };
  });
}

function layerModel(storedLayer: StoredLayer): OnCallDutyPolicyScheduleLayer {
  const layer: OnCallDutyPolicyScheduleLayer =
    new OnCallDutyPolicyScheduleLayer();
  const anchor: Date = OneUptimeDate.addRemoveDays(
    OneUptimeDate.getCurrentDate(),
    -30,
  );

  layer._id = storedLayer.id;
  layer.name = storedLayer.name;
  layer.order = storedLayer.order;
  layer.projectId = new ObjectID(PROJECT_ID);
  layer.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
  layer.startsAt = anchor;
  layer.handOffTime = anchor;
  layer.rotation = Recurring.fromJSON({
    _type: "Recurring",
    value: {
      intervalType: EventInterval.Day,
      intervalCount: { _type: "PositiveNumber", value: 1 },
    },
  } as JSONObject);

  if (storedLayer.activeHour) {
    layer.restrictionTimes = dailyRestriction(
      storedLayer.activeHour.start,
      storedLayer.activeHour.end,
      "UTC",
    );
  } else {
    const restrictionTimes: RestrictionTimes = new RestrictionTimes();
    restrictionTimes.restictionType = RestrictionType.None;
    layer.restrictionTimes = restrictionTimes;
  }

  return layer;
}

function rowModel(storedLayer: StoredLayer): OnCallDutyPolicyScheduleLayerUser {
  const person: User = new User();
  person._id = storedLayer.userId!;
  person.name = new Name("Alice Andersson");
  person.email = new Email("alice@example.com");

  const row: OnCallDutyPolicyScheduleLayerUser =
    new OnCallDutyPolicyScheduleLayerUser();
  row._id = `${storedLayer.id.slice(0, -3)}1${storedLayer.id.slice(-2)}`;
  row.order = 1;
  row.userId = new ObjectID(storedLayer.userId!);
  row.user = person;
  row.onCallDutyPolicyScheduleLayerId = new ObjectID(storedLayer.id);
  row.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
  row.projectId = new ObjectID(PROJECT_ID);
  return row;
}

beforeEach(() => {
  OneUptimeDate.setUserTimezone(Timezone.UTC);
  LeaveGuard.reset();
  coversOnlyActiveHours = false;
  stored = [];

  getItemMock.mockImplementation(async (params: any): Promise<any> => {
    if (params.modelType === OnCallDutyPolicySchedule) {
      const schedule: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
      schedule._id = SCHEDULE_ID;
      schedule.timezone = Timezone.UTC;
      schedule.coversOnlyActiveHours = coversOnlyActiveHours;
      return schedule;
    }

    if (params.modelType === OnCallDutyPolicyScheduleLayer) {
      const layer: StoredLayer | undefined = stored.find(
        (each: StoredLayer): boolean => {
          return each.id.toLowerCase() === params.id.toString().toLowerCase();
        },
      );
      return layer ? layerModel(layer) : null;
    }

    return null;
  });

  getListMock.mockImplementation(async (params: any): Promise<any> => {
    if (params.modelType === OnCallDutyPolicyScheduleLayer) {
      return list(stored.map(layerModel));
    }

    if (params.modelType === OnCallDutyPolicyScheduleLayerUser) {
      return list(
        stored
          .filter((layer: StoredLayer): boolean => {
            return Boolean(layer.userId);
          })
          .map(rowModel),
      );
    }

    return list([]);
  });
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  getItemMock.mockReset();
  jest.restoreAllMocks();
  LeaveGuard.reset();
  OneUptimeDate.setUserTimezone(null);
});

async function renderLayers(): Promise<void> {
  render(
    <MemoryRouter>
      <Layers
        onCallDutyPolicyScheduleId={new ObjectID(SCHEDULE_ID)}
        projectId={new ObjectID(PROJECT_ID)}
      />
    </MemoryRouter>,
  );

  await waitFor(
    () => {
      expect(screen.getAllByText("On call right now").length).toBeGreaterThan(
        0,
      );
    },
    { timeout: 20000 },
  );

  await act(async () => {
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 50);
    });
  });
}

// The warning above the layers, if the page shows one.
function coverageWarning(): HTMLElement | null {
  return (
    screen
      .queryAllByText(/coverage gaps? in the next/)
      .map((element: HTMLElement): HTMLElement | null => {
        return element.closest("div.border-amber-200");
      })
      .find((element: HTMLElement | null): boolean => {
        return Boolean(element);
      }) || null
  );
}

// An office-hours schedule: Alice, on call an hour a day.
function anOfficeHoursSchedule(): void {
  stored = [
    {
      id: FIRST,
      name: "Office",
      order: 1,
      userId: ALICE,
      activeHour: hoursAhead()[0],
    },
  ];
}

describe("the Layers page of a schedule that covers only its layers' active hours", () => {
  test("REGRESSION (#12654): with nobody missing inside its hours, it says nothing - its evenings are no gaps", async () => {
    anOfficeHoursSchedule();
    coversOnlyActiveHours = true;

    await renderLayers();

    expect(coverageWarning()).toBeNull();
    expect(document.body).not.toHaveTextContent(
      "alerts routed to this schedule will notify no one",
    );
    expect(screen.getByTestId(OFF_HOURS_NOW_TEST_ID)).toBeInTheDocument();
    expect(
      screen.queryByTestId(SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID),
    ).toBeNull();
  });

  test("a layer nobody is in still leaves gaps inside the hours, said as a share of them", async () => {
    stored = [
      {
        id: FIRST,
        name: "Office",
        order: 1,
        userId: ALICE,
        activeHour: hoursAhead()[0],
      },
      {
        id: SECOND,
        name: "Afternoon",
        order: 2,
        userId: null,
        activeHour: hoursAhead()[1],
      },
    ];
    coversOnlyActiveHours = true;

    await renderLayers();

    const warning: HTMLElement | null = coverageWarning();

    expect(warning).not.toBeNull();
    /*
     * Half of the on-call hours - give or take the hour at either end of
     * the three months.
     */
    expect(warning).toHaveTextContent(
      /Someone is on call for (49|50|51)% of the on-call hours in that window\. During the rest of them, alerts routed to this schedule will notify no one\./,
    );
    // Covering only its active hours already: nothing to suggest.
    expect(
      within(warning!).queryByTestId(SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID),
    ).toBeNull();
  });
});

describe("the Layers page of the same schedule, left to cover around the clock", () => {
  test("warns of every evening, as before - and says once how to cover only the layers' active hours", async () => {
    anOfficeHoursSchedule();

    await renderLayers();

    const warning: HTMLElement | null = coverageWarning();

    expect(warning).not.toBeNull();
    expect(warning).toHaveTextContent("Someone is on call for");
    expect(warning).toHaveTextContent(
      "of that window. During the rest, alerts routed to this schedule will notify no one.",
    );

    const suggestion: HTMLElement = within(warning!).getByTestId(
      SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID,
    );

    expect(suggestion).toHaveTextContent(
      "If nobody is meant to be on call outside the layers' active hours, cover only those hours.",
    );

    // Once on the page: not again under the Final Schedule.
    expect(
      screen.getAllByTestId(SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID),
    ).toHaveLength(1);

    const link: HTMLElement = within(suggestion).getByRole("link", {
      name: ScheduleOnCallHoursCopy.suggestionLink,
    });

    expect(link.getAttribute("href")).toBe(
      `/dashboard/${PROJECT_ID}/on-call-duty/schedules/${SCHEDULE_ID}#${SCHEDULE_ON_CALL_HOURS_PLACE}`,
    );
  });

  test("gaps all inside the layers' active hours - a layer on call around the clock with nobody in it - suggest nothing", async () => {
    stored = [
      { id: FIRST, name: "Around the clock", order: 1, userId: null },
      {
        id: SECOND,
        name: "Office",
        order: 2,
        userId: ALICE,
        activeHour: hoursAhead()[0],
      },
    ];

    await renderLayers();

    expect(coverageWarning()).not.toBeNull();
    expect(
      screen.queryByTestId(SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID),
    ).toBeNull();
  });
});
