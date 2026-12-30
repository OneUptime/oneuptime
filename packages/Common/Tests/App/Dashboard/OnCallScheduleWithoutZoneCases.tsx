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
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A SCHEDULE WITHOUT A TIME ZONE READS THE SAME WHEREVER IT IS OPENED.
 *
 * The server pages such a schedule in UTC. Its Layers page worked out the
 * shifts, and showed and took the times of the layers, on the clock of whoever
 * looked. The cases run with the browser in three zones (the @timezone
 * docblock of each file calling this): New York, whose clocks change, so that
 * hours and hand-offs saved in winter came out an hour early in summer; Tokyo,
 * where a hand-off on the last evening of a month is on the first of the next,
 * so that a monthly turn ended on another day; and UTC.
 *
 * On the real page, with only the network, the calendar's grid and the zone
 * picker's dialog stubbed.
 */

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();

interface GridEvent {
  title: string;
  start: Date;
  end: Date;
}

// What the timeline handed its grid last.
let gridEvents: Array<GridEvent> = [];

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
            return "20729000-0000-4000-8000-0000000000aa";
          },
        };
      },
      getProfilePictureRoute: (): string => {
        return "/picture";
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
            return "20729000-0000-4000-8000-000000000001";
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
      count: async (): Promise<number> => {
        return 0;
      },
    },
  };
});

jest.mock("../../../UI/Components/Calendar/Calendar", () => {
  return {
    __esModule: true,
    default: (props: { events?: Array<GridEvent> | undefined }) => {
      gridEvents = props.events || [];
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

// The picker's dialog is a searchable menu: here each zone is a click away.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/TimezoneSelectButton",
  () => {
    return {
      __esModule: true,
      default: (props: {
        value?: string | undefined;
        placeholder?: string | undefined;
        modalDescription?: string | undefined;
        dataTestId?: string | undefined;
        onChange: (value: string | undefined) => void;
      }) => {
        return (
          <div data-testid={props.dataTestId}>
            <span>{props.value || props.placeholder}</span>
            <p>{props.modalDescription}</p>
            {["Asia/Tokyo", "Europe/Berlin"].map((zone: string) => {
              return (
                <button
                  key={zone}
                  type="button"
                  onClick={() => {
                    props.onChange(zone);
                  }}
                >
                  {`Choose ${zone}`}
                </button>
              );
            })}
          </div>
        );
      },
    };
  },
);

import Layers from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/Layers";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "../../../Models/DatabaseModels/User";
import OneUptimeDate from "../../../Types/Date";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";

const PROJECT_ID: ObjectID = new ObjectID(
  "20729000-0000-4000-8000-000000000001",
);
const SCHEDULE_ID: ObjectID = new ObjectID(
  "20729000-0000-4000-8000-000000000002",
);
const OFFICE_HOURS_ID: ObjectID = new ObjectID(
  "20729000-0000-4000-8000-000000000003",
);
const REST_OF_THE_DAY_ID: ObjectID = new ObjectID(
  "20729000-0000-4000-8000-000000000004",
);

// A Wednesday in summer: 12:30 in New York, 01:30 on Thursday in Tokyo.
const NOW: Date = new Date("2026-07-29T16:30:00.000Z");

/*
 * Who the server has on call from Tuesday to Thursday: Alice and Bob a day
 * each from 09:00 to 17:00 UTC, and Dan the rest of the day until his month
 * ends on the 28th at 20:00 UTC, when Carol's begins. schedule_math.rs
 * (ou-domain-incidents) holds the server to the same schedule and shifts.
 */
const SHIFTS_OF_THE_SERVER: Array<Array<string>> = [
  ["Alice", "2026-07-28T09:00", "2026-07-28T17:00"],
  ["Dan", "2026-07-28T17:00", "2026-07-28T20:00"],
  ["Carol", "2026-07-28T20:00", "2026-07-29T09:00"],
  ["Bob", "2026-07-29T09:00", "2026-07-29T17:00"],
  ["Carol", "2026-07-29T17:00", "2026-07-30T09:00"],
  ["Alice", "2026-07-30T09:00", "2026-07-30T17:00"],
  ["Carol", "2026-07-30T17:00", "2026-07-31T09:00"],
];

function every(interval: EventInterval): Recurring {
  const rotation: Recurring = Recurring.getDefault();
  rotation.intervalType = interval;
  return rotation;
}

function layerOf(data: {
  id: ObjectID;
  name: string;
  order: number;
  startsAt: string;
  handOffTime: string;
  rotation: Recurring;
  restrictionTimes: RestrictionTimes;
}): OnCallDutyPolicyScheduleLayer {
  const layer: OnCallDutyPolicyScheduleLayer =
    new OnCallDutyPolicyScheduleLayer();
  layer.id = data.id;
  layer.projectId = PROJECT_ID;
  layer.onCallDutyPolicyScheduleId = SCHEDULE_ID;
  layer.name = data.name;
  layer.order = data.order;
  layer.startsAt = new Date(data.startsAt);
  layer.handOffTime = new Date(data.handOffTime);
  layer.rotation = data.rotation;
  layer.restrictionTimes = data.restrictionTimes;
  return layer;
}

function savedLayers(): Array<OnCallDutyPolicyScheduleLayer> {
  const officeHours: RestrictionTimes = new RestrictionTimes();
  officeHours.restrictionType = RestrictionType.Daily;
  officeHours.dayRestrictionTimes = {
    startTime: new Date("2026-01-05T09:00:00.000Z"),
    endTime: new Date("2026-01-05T17:00:00.000Z"),
  };

  return [
    layerOf({
      id: OFFICE_HOURS_ID,
      name: "Office hours",
      order: 1,
      startsAt: "2026-01-05T09:00:00.000Z",
      handOffTime: "2026-01-06T09:00:00.000Z",
      rotation: every(EventInterval.Day),
      restrictionTimes: officeHours,
    }),
    layerOf({
      id: REST_OF_THE_DAY_ID,
      name: "Rest of the day",
      order: 2,
      startsAt: "2026-01-31T20:00:00.000Z",
      handOffTime: "2026-02-28T20:00:00.000Z",
      rotation: every(EventInterval.Month),
      restrictionTimes: RestrictionTimes.getDefault(),
    }),
  ];
}

function savedPeople(): Array<OnCallDutyPolicyScheduleLayerUser> {
  return ["Alice", "Bob", "Carol", "Dan"].map(
    (name: string, index: number): OnCallDutyPolicyScheduleLayerUser => {
      const user: User = new User();
      user.id = new ObjectID(`20729000-0000-4000-8000-0000000000b${index}`);
      user.name = name as never;
      user.email = `${name.toLowerCase()}@example.com` as never;

      const layerUser: OnCallDutyPolicyScheduleLayerUser =
        new OnCallDutyPolicyScheduleLayerUser();
      layerUser.id = new ObjectID(
        `20729000-0000-4000-8000-0000000000c${index}`,
      );
      layerUser.onCallDutyPolicyScheduleLayerId =
        index < 2 ? OFFICE_HOURS_ID : REST_OF_THE_DAY_ID;
      layerUser.userId = user.id;
      layerUser.user = user;
      layerUser.order = (index % 2) + 1;
      return layerUser;
    },
  );
}

function list(data: Array<unknown>): JSONObject {
  return { data, count: data.length, skip: 0, limit: 50 } as JSONObject;
}

// The timeline's shifts that start from Tuesday to Thursday, to the minute.
function shiftsOnTheTimeline(): Array<Array<string>> {
  return gridEvents
    .map((event: GridEvent): Array<string> => {
      return [
        event.title,
        event.start.toISOString().slice(0, 16),
        event.end.toISOString().slice(0, 16),
      ];
    })
    .filter((shift: Array<string>): boolean => {
      return shift[1]! >= "2026-07-28" && shift[1]! < "2026-07-31";
    })
    .sort((a: Array<string>, b: Array<string>): number => {
      return a[1]!.localeCompare(b[1]!);
    });
}

// The clocks of the open layer: its hand-off, and from when to when it is on call.
function clocksOfTheForm(): Array<string> {
  const minutes: Array<HTMLElement> = screen.getAllByLabelText("Minutes");

  return screen
    .getAllByLabelText("Hours")
    .map((hours: HTMLElement, index: number): string => {
      return `${(hours as HTMLInputElement).value}:${(minutes[index] as HTMLInputElement).value}`;
    });
}

async function setClock(index: number, time: string): Promise<string> {
  fireEvent.click(screen.getAllByLabelText("Hours")[index]!);

  const dialog: HTMLElement = await screen.findByRole("dialog", {
    name: "Select time",
  });
  const said: string = dialog.textContent || "";
  const [hours, minutes]: Array<string> = time.split(":");

  fireEvent.change(within(dialog).getByLabelText("Hours"), {
    target: { value: hours },
  });
  fireEvent.change(within(dialog).getByLabelText("Minutes"), {
    target: { value: minutes },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Apply" }));

  return said;
}

async function openTheLayersPage(): Promise<void> {
  render(
    <MemoryRouter>
      <Layers onCallDutyPolicyScheduleId={SCHEDULE_ID} projectId={PROJECT_ID} />
    </MemoryRouter>,
  );

  // The first layer opens by itself, over the timeline.
  await screen.findByTestId("layer-config-form");
  await waitFor(() => {
    expect(screen.getByTestId("layers-preview")).toHaveAttribute(
      "data-overrides",
      "resolved",
    );
  });
}

// Saves the page, and gives back what it wrote: one record each.
async function saveChanges(): Promise<Array<any>> {
  await act(async (): Promise<void> => {
    fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
  });
  await screen.findByTestId("layers-save-bar-saved");

  return updateByIdMock.mock.calls.map((call: Array<any>): any => {
    return call[0];
  });
}

export default function describeScheduleWithoutZone(browserZone: string): void {
  describe(`a schedule without a time zone, in a browser in ${browserZone}`, () => {
    beforeEach(() => {
      // Only the clock stands still: timers go on, for the page and for waitFor.
      jest.useFakeTimers({
        now: NOW,
        doNotFake: [
          "hrtime",
          "nextTick",
          "performance",
          "queueMicrotask",
          "requestAnimationFrame",
          "cancelAnimationFrame",
          "requestIdleCallback",
          "cancelIdleCallback",
          "setImmediate",
          "clearImmediate",
          "setInterval",
          "clearInterval",
          "setTimeout",
          "clearTimeout",
        ],
      });
      jest
        .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
        .mockReturnValue(false);

      gridEvents = [];

      getItemMock.mockImplementation(async (): Promise<unknown> => {
        const schedule: OnCallDutyPolicySchedule =
          new OnCallDutyPolicySchedule();
        schedule.id = SCHEDULE_ID;
        return schedule;
      });
      getListMock.mockImplementation(async (params: any): Promise<unknown> => {
        if (params.modelType === OnCallDutyPolicyScheduleLayer) {
          return list(savedLayers());
        }

        if (params.modelType === OnCallDutyPolicyScheduleLayerUser) {
          return list(savedPeople());
        }

        return list([]);
      });
      updateByIdMock.mockResolvedValue({});
    });

    afterEach(() => {
      cleanup();
      getListMock.mockReset();
      getItemMock.mockReset();
      updateByIdMock.mockReset();
      jest.restoreAllMocks();
      jest.useRealTimers();
    });

    test("this browser is in that zone", () => {
      expect(OneUptimeDate.getCurrentTimezone().toString()).toBe(browserZone);
    });

    test("the timeline, on call now and the layer's summary show the shifts the server pages by", async () => {
      await openTheLayersPage();

      await waitFor(() => {
        expect(shiftsOnTheTimeline()).toEqual(SHIFTS_OF_THE_SERVER);
      });

      const onCallNow: Array<string> = screen
        .getAllByTestId("layer-card-live-status")
        .map((status: HTMLElement): string => {
          return status.textContent || "";
        });
      expect(onCallNow).toEqual(["Bob on call now", "Carol on call now"]);

      expect(document.body).toHaveTextContent("Daily 09:00 – 17:00 (UTC)");
      expect(
        within(screen.getByTestId("layer-upcoming-turns"))
          .getAllByTestId("hand-off-moment")
          .slice(0, 2)
          .map((moment: HTMLElement): string => {
            return moment.querySelector("bdi")!.textContent || "";
          }),
      ).toEqual(["Wed, Jul 29, 09:00", "Wed, Jul 29, 17:00"]);
    });

    test("the forms show and take the times in UTC, and say so", async () => {
      await openTheLayersPage();

      expect(clocksOfTheForm()).toEqual(["09:00", "09:00", "17:00"]);
      // Under the hand-off and under Effective from, and under the hours.
      expect(
        screen.getAllByText("This time is in the schedule's timezone: UTC."),
      ).toHaveLength(2);
      expect(
        screen.getByText("These times are in the schedule's timezone: UTC."),
      ).toBeInTheDocument();

      expect(await setClock(0, "10:30")).toContain(
        "This time is in the schedule's timezone: UTC.",
      );
      expect(await setClock(1, "08:15")).toContain(
        "These times are in the schedule's timezone: UTC.",
      );
      expect(clocksOfTheForm()).toEqual(["10:30", "08:15", "17:00"]);

      const startsAt: HTMLInputElement = screen.getByTestId(
        "layer-effective-from",
      ) as HTMLInputElement;
      expect(startsAt.value).toBe("2026-01-05T09:00");
      fireEvent.change(startsAt, { target: { value: "2026-01-05T07:45" } });

      const saved: Array<any> = await saveChanges();
      expect(saved).toHaveLength(1);

      const written: any = saved[0];
      expect(written.modelType).toBe(OnCallDutyPolicyScheduleLayer);
      expect(written.data.startsAt.toISOString()).toBe(
        "2026-01-05T07:45:00.000Z",
      );
      expect(written.data.handOffTime.toISOString()).toBe(
        "2026-01-05T10:30:00.000Z",
      );
      expect(
        written.data.restrictionTimes.dayRestrictionTimes.startTime
          .toISOString()
          .slice(11, 16),
      ).toBe("08:15");
    });

    test("its first time zone keeps the moments, whichever was tried before", async () => {
      await openTheLayersPage();

      const zone: HTMLElement = screen.getByTestId("schedule-timezone-button");
      expect(zone).toHaveTextContent("Not set: UTC is used");
      expect(zone).toHaveTextContent("Each time below stays the same moment");

      fireEvent.click(
        within(zone).getByRole("button", { name: "Choose Asia/Tokyo" }),
      );
      expect(clocksOfTheForm()).toEqual(["18:00", "18:00", "02:00"]);

      fireEvent.click(
        within(zone).getByRole("button", { name: "Choose Europe/Berlin" }),
      );
      expect(clocksOfTheForm()).toEqual(["10:00", "10:00", "18:00"]);
      expect(
        screen.getAllByText(
          "This time is in the schedule's timezone: Europe/Berlin.",
        ),
      ).toHaveLength(2);

      // The zone alone is written: the layers are as they were.
      expect(await saveChanges()).toEqual([
        {
          modelType: OnCallDutyPolicySchedule,
          id: SCHEDULE_ID,
          data: { timezone: "Europe/Berlin" },
        },
      ]);
    });
  });
}
