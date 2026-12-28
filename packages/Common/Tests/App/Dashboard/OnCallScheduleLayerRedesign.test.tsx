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
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return ["ProjectOwner"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: ["ProjectOwner"] };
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
            return "11675000-0000-4000-8000-0000000000aa";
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

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "11675000-0000-4000-8000-000000000001";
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
      updateById: (...args: Array<any>) => {
        return updateByIdMock(...args);
      },
      create: (...args: Array<any>) => {
        return createMock(...args);
      },
      count: async (): Promise<number> => {
        return 0;
      },
      deleteItem: async (): Promise<void> => {
        return undefined;
      },
    },
  };
});

import Layers from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/Layers";
import {
  RotationCadence,
  computeAlignedHandOffTime,
  ensureHandOffAtOrAfterStart,
  getHandOffClockPartsInTimezone,
  getHandOffDayInTimezone,
  getRotationCadence,
  getRotationForCadence,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerRotationUtil";
import { reprojectLayerToTimezone } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayersDraft";
import {
  RestrictionPresetKind,
  buildRestrictionPreset,
  detectRestrictionPreset,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/RestrictionPresets";
import RestrictionTimesFieldElement from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/RestrictionTimesFieldElement";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "../../../Models/DatabaseModels/User";
import CalendarEvent from "../../../Types/Calendar/CalendarEvent";
import { Moment } from "../../../Types/Date";
import DayOfWeek from "../../../Types/Day/DayOfWeek";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import ObjectID from "../../../Types/ObjectID";
import ScheduleResolution from "../../../Types/OnCallDutyPolicy/ScheduleResolution";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import PositiveNumber from "../../../Types/PositiveNumber";
import Timezone from "../../../Types/Timezone";

const PROJECT_ID: ObjectID = new ObjectID(
  "11675000-0000-4000-8000-000000000001",
);
const SCHEDULE_ID: ObjectID = new ObjectID(
  "11675000-0000-4000-8000-000000000002",
);
const LAYER_ID: ObjectID = new ObjectID("11675000-0000-4000-8000-000000000003");
const USER_ID: ObjectID = new ObjectID("11675000-0000-4000-8000-0000000000aa");

describe("LayerRotationUtil: cadence and aligned handoff (issue #11675)", () => {
  test("classifies Daily, Weekly, and Custom cadences accurately", () => {
    expect(
      getRotationCadence(getRotationForCadence(RotationCadence.Daily)),
    ).toBe(RotationCadence.Daily);
    expect(
      getRotationCadence(getRotationForCadence(RotationCadence.Weekly)),
    ).toBe(RotationCadence.Weekly);

    const biweekly: Recurring = new Recurring();
    biweekly.intervalType = EventInterval.Week;
    biweekly.intervalCount = new PositiveNumber(2);
    expect(getRotationCadence(biweekly)).toBe(RotationCadence.Custom);
  });

  test("computeAlignedHandOffTime keeps handOffTime >= startsAt on the requested weekday and clock", () => {
    const tz: string = "America/New_York";
    const startsAt: Date = Moment.tz(
      "2026-06-10 14:00",
      "YYYY-MM-DD HH:mm",
      tz,
    ).toDate(); // Wednesday 14:00 EDT

    const handOff: Date = computeAlignedHandOffTime({
      startsAt,
      rotation: getRotationForCadence(RotationCadence.Weekly),
      handOffDay: DayOfWeek.Monday,
      hour: 9,
      minute: 30,
      timezone: tz,
    });

    expect(handOff.getTime()).toBeGreaterThanOrEqual(startsAt.getTime());
    expect(getHandOffDayInTimezone(handOff, tz)).toBe(DayOfWeek.Monday);
    expect(getHandOffClockPartsInTimezone(handOff, tz)).toEqual({
      hour: 9,
      minute: 30,
    });
  });

  test("ensureHandOffAtOrAfterStart advances an earlier handoff without losing clock time", () => {
    const tz: string = "Asia/Tokyo";
    const startsAt: Date = Moment.tz(
      "2026-09-10 12:00",
      "YYYY-MM-DD HH:mm",
      tz,
    ).toDate();
    const earlierHandOff: Date = Moment.tz(
      "2026-09-01 09:00",
      "YYYY-MM-DD HH:mm",
      tz,
    ).toDate();

    const aligned: Date | undefined = ensureHandOffAtOrAfterStart({
      startsAt,
      handOffTime: earlierHandOff,
      rotation: getRotationForCadence(RotationCadence.Daily),
      timezone: tz,
    });

    expect(aligned).toBeDefined();
    expect(aligned!.getTime()).toBeGreaterThanOrEqual(startsAt.getTime());
    expect(getHandOffClockPartsInTimezone(aligned!, tz)).toEqual({
      hour: 9,
      minute: 0,
    });
  });
});

describe("RestrictionPresets: 1-click presets & overnight trap fix (issue #11675)", () => {
  test("Business hours preset creates 5 per-day Mon–Fri 09:00–17:00 windows and NEVER pages overnight Mon–Thu", () => {
    const tz: string = "America/New_York";
    const preset: RestrictionTimes = buildRestrictionPreset(
      RestrictionPresetKind.BusinessHours,
      tz,
    );

    expect(preset.restictionType).toBe(RestrictionType.Weekly);
    expect(preset.weeklyRestrictionTimes).toHaveLength(5);
    expect(detectRestrictionPreset(preset, tz)).toBe(
      RestrictionPresetKind.BusinessHours,
    );

    for (const w of preset.weeklyRestrictionTimes) {
      expect(w.startDay).toBe(w.endDay);
      expect(Moment.tz(w.startTime, tz).format("HH:mm")).toBe("09:00");
      expect(Moment.tz(w.endTime, tz).format("HH:mm")).toBe("17:00");
    }

    // Verify with ScheduleResolution: Monday 22:00 (overnight!) MUST have zero coverage, Tuesday 10:00 MUST have coverage.
    const user: User = new User();
    user.id = USER_ID;
    const events: Array<CalendarEvent> = ScheduleResolution.resolve({
      layers: [
        {
          users: [user],
          startDateTimeOfLayer: Moment.tz(
            "2026-01-01 00:00",
            "YYYY-MM-DD HH:mm",
            tz,
          ).toDate(),
          handOffTime: Moment.tz(
            "2026-01-05 09:00",
            "YYYY-MM-DD HH:mm",
            tz,
          ).toDate(),
          rotation: getRotationForCadence(RotationCadence.Weekly),
          restrictionTimes: preset,
          timezone: tz,
        },
      ],
      overrides: [],
      calendarStartDate: Moment.tz(
        "2026-01-12 00:00",
        "YYYY-MM-DD HH:mm",
        tz,
      ).toDate(),
      calendarEndDate: Moment.tz(
        "2026-01-19 00:00",
        "YYYY-MM-DD HH:mm",
        tz,
      ).toDate(),
    }).events;

    const isCoveredAt: (wallClock: string) => boolean = (
      wallClock: string,
    ): boolean => {
      const t: number = Moment.tz(wallClock, "YYYY-MM-DD HH:mm", tz)
        .toDate()
        .getTime();
      return events.some((e: CalendarEvent): boolean => {
        return e.start.getTime() <= t && t < e.end.getTime();
      });
    };

    expect(isCoveredAt("2026-01-12 10:00")).toBe(true); // Monday 10:00
    expect(isCoveredAt("2026-01-12 22:00")).toBe(false); // Monday 22:00 (overnight trap fixed!)
    expect(isCoveredAt("2026-01-13 03:00")).toBe(false); // Tuesday 03:00
    expect(isCoveredAt("2026-01-13 10:00")).toBe(true); // Tuesday 10:00
    expect(isCoveredAt("2026-01-17 12:00")).toBe(false); // Saturday 12:00
  });

  test("Weeknights & weekends and Weekdays only presets build and detect cleanly", () => {
    const tz: string = "Europe/London";

    const offHours: RestrictionTimes = buildRestrictionPreset(
      RestrictionPresetKind.WeeknightsAndWeekends,
      tz,
    );
    expect(offHours.restictionType).toBe(RestrictionType.Weekly);
    expect(offHours.weeklyRestrictionTimes.length).toBeGreaterThanOrEqual(5);
    expect(detectRestrictionPreset(offHours, tz)).toBe(
      RestrictionPresetKind.WeeknightsAndWeekends,
    );

    const weekdays: RestrictionTimes = buildRestrictionPreset(
      RestrictionPresetKind.WeekdaysOnly,
      tz,
    );
    expect(weekdays.restictionType).toBe(RestrictionType.Weekly);
    expect(weekdays.weeklyRestrictionTimes).toHaveLength(1);
    expect(weekdays.weeklyRestrictionTimes[0]!.startDay).toBe(DayOfWeek.Monday);
    expect(weekdays.weeklyRestrictionTimes[0]!.endDay).toBe(DayOfWeek.Saturday);
    expect(detectRestrictionPreset(weekdays, tz)).toBe(
      RestrictionPresetKind.WeekdaysOnly,
    );
  });

  test("reprojectLayerToTimezone preserves Mon–Fri 09:00–17:00 wall-clock with zero weekday desync", () => {
    const layer: OnCallDutyPolicyScheduleLayer =
      new OnCallDutyPolicyScheduleLayer();
    layer.id = LAYER_ID;
    layer.name = "Primary";
    layer.startsAt = Moment.tz(
      "2026-01-05 01:00",
      "YYYY-MM-DD HH:mm",
      "Europe/Warsaw",
    ).toDate();
    layer.handOffTime = Moment.tz(
      "2026-01-12 01:00",
      "YYYY-MM-DD HH:mm",
      "Europe/Warsaw",
    ).toDate();
    layer.rotation = getRotationForCadence(RotationCadence.Weekly);
    layer.restrictionTimes = buildRestrictionPreset(
      RestrictionPresetKind.BusinessHours,
      "Europe/Warsaw",
    );

    const moved: OnCallDutyPolicyScheduleLayer = reprojectLayerToTimezone({
      layer,
      fromTimezone: "Europe/Warsaw",
      toTimezone: "America/New_York",
    });

    expect(
      Moment.tz(moved.startsAt, "America/New_York").format("dddd HH:mm"),
    ).toBe("Monday 01:00");
    expect(
      Moment.tz(moved.handOffTime, "America/New_York").format("dddd HH:mm"),
    ).toBe("Monday 01:00");
    expect(moved.restrictionTimes!.weeklyRestrictionTimes).toHaveLength(5);
    expect(
      Moment.tz(
        moved.restrictionTimes!.weeklyRestrictionTimes[0]!.startTime,
        "America/New_York",
      ).format("dddd HH:mm"),
    ).toBe("Monday 09:00");
    expect(
      Moment.tz(
        moved.restrictionTimes!.weeklyRestrictionTimes[4]!.endTime,
        "America/New_York",
      ).format("dddd HH:mm"),
    ).toBe("Friday 17:00");
  });
});

describe("RestrictionTimesFieldElement presets and day-of-week toggles", () => {
  afterEach(() => {
    cleanup();
  });

  test("1-click Business hours preset and day toggle emit per-day windows", () => {
    const onChange: MockFunction = getJestMockFunction();

    const { rerender } = render(
      <RestrictionTimesFieldElement
        value={RestrictionTimes.getDefault()}
        timezone="America/New_York"
        onChange={onChange}
      />,
    );

    fireEvent.click(screen.getByTestId("restriction-preset-business-hours"));

    expect(onChange).toHaveBeenCalledTimes(1);
    const businessHours: RestrictionTimes = onChange.mock
      .calls[0]![0] as RestrictionTimes;
    expect(businessHours.weeklyRestrictionTimes).toHaveLength(5);

    rerender(
      <RestrictionTimesFieldElement
        value={businessHours}
        timezone="America/New_York"
        onChange={onChange}
      />,
    );

    /*
     * A preset is one choice, its days not open under it (#13777): Custom
     * opens them, on the preset's own hours, changing nothing yet.
     */
    expect(screen.queryByTestId("weekly-day-toggle-5")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("restriction-preset-custom"));
    expect(onChange).toHaveBeenCalledTimes(1);

    // Toggle Saturday (index 5 in Mon=0..Sun=6) ON.
    fireEvent.click(screen.getByTestId("weekly-day-toggle-5"));
    expect(onChange).toHaveBeenCalledTimes(2);
    const withSaturday: RestrictionTimes = onChange.mock
      .calls[1]![0] as RestrictionTimes;
    expect(withSaturday.weeklyRestrictionTimes).toHaveLength(6);
  });
});

describe("Unified draft save model on Layers page (issue #11675)", () => {
  beforeEach(() => {
    const schedule: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
    schedule._id = SCHEDULE_ID.toString();
    schedule.timezone = Timezone.AmericaNew_York;

    const layer: OnCallDutyPolicyScheduleLayer =
      new OnCallDutyPolicyScheduleLayer();
    layer._id = LAYER_ID.toString();
    layer.id = LAYER_ID;
    layer.name = "Primary";
    layer.order = 1;
    layer.startsAt = Moment.tz(
      "2026-01-05 09:00",
      "YYYY-MM-DD HH:mm",
      "America/New_York",
    ).toDate();
    layer.handOffTime = Moment.tz(
      "2026-01-12 09:00",
      "YYYY-MM-DD HH:mm",
      "America/New_York",
    ).toDate();
    layer.rotation = getRotationForCadence(RotationCadence.Weekly);
    layer.restrictionTimes = RestrictionTimes.getDefault();

    const user: User = new User();
    user._id = USER_ID.toString();
    user.id = USER_ID;
    user.name = "Alice" as never;

    const layerUser: OnCallDutyPolicyScheduleLayerUser =
      new OnCallDutyPolicyScheduleLayerUser();
    layerUser._id = "11675000-0000-4000-8000-0000000000bb";
    layerUser.onCallDutyPolicyScheduleLayerId = LAYER_ID;
    layerUser.userId = USER_ID;
    layerUser.user = user;
    layerUser.order = 1;

    getItemMock.mockResolvedValue(schedule);
    getListMock.mockImplementation(async (params: any) => {
      if (params.modelType === OnCallDutyPolicyScheduleLayer) {
        return { data: [layer], count: 1, skip: 0, limit: 50 };
      }
      if (params.modelType === OnCallDutyPolicyScheduleLayerUser) {
        return { data: [layerUser], count: 1, skip: 0, limit: 50 };
      }
      return { data: [], count: 0, skip: 0, limit: 50 };
    });
    updateByIdMock.mockResolvedValue({});
  });

  afterEach(() => {
    cleanup();
    jest.clearAllMocks();
  });

  test("editing layer name and applying Business hours preset previews live and saves via one Save changes bar", async () => {
    render(
      <MemoryRouter>
        <Layers
          onCallDutyPolicyScheduleId={SCHEDULE_ID}
          projectId={PROJECT_ID}
        />
      </MemoryRouter>,
    );

    const nameInput: HTMLInputElement = (await screen.findByDisplayValue(
      "Primary",
    )) as HTMLInputElement;

    // No separate per-layer Save Layer button exists anymore.
    expect(
      screen.queryByRole("button", { name: "Save Layer" }),
    ).not.toBeInTheDocument();

    fireEvent.change(nameInput, { target: { value: "Weekday Primary" } });
    fireEvent.click(screen.getByTestId("restriction-preset-business-hours"));

    // Nothing written to server yet; Final schedule marks unsaved changes; Save bar lists settings updated.
    expect(updateByIdMock).not.toHaveBeenCalled();
    expect(
      await screen.findByTestId("final-schedule-unsaved"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("layers-save-bar")).toHaveTextContent(
      "Settings updated in Weekday Primary",
    );

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
    });

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledWith(
        expect.objectContaining({
          modelType: OnCallDutyPolicyScheduleLayer,
          data: expect.objectContaining({
            name: "Weekday Primary",
          }),
        }),
      );
    });
  });
});
