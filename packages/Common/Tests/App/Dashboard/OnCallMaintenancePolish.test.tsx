/** @timezone UTC */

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

const getListMock: MockFunction = getJestMockFunction();
let lastOverrideModalProps: Record<string, any> | null = null;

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

jest.mock("../../../UI/Components/Calendar/Calendar", () => {
  return {
    __esModule: true,
    default: (props: any) => {
      return (
        <ul data-testid="mock-preview-calendar">
          {(props.events || []).map((event: any, index: number) => {
            return (
              <li key={index} className="rbc-event">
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

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/UserOverrideFormModal",
  () => {
    return {
      __esModule: true,
      default: (props: Record<string, any>) => {
        lastOverrideModalProps = props;
        return (
          <div
            data-testid="mock-layers-override-modal"
            data-away-user-id={props["initialAwayUserId"] || ""}
            data-policy-id={props["onCallDutyPolicyId"]?.toString() || ""}
            data-schedule-id={
              props["onCallDutyPolicyScheduleId"]?.toString() || ""
            }
            data-starts-at={
              props["initialTimes"]?.startsAt?.toISOString() || ""
            }
            data-ends-at={props["initialTimes"]?.endsAt?.toISOString() || ""}
          >
            <button
              type="button"
              data-testid="mock-layers-override-save"
              onClick={() => {
                props["onSaved"]?.();
              }}
            >
              Save
            </button>
          </div>
        );
      },
    };
  },
);

import LayersPreview from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayersPreview";
import {
  getMaintenanceWindowProgress,
  MaintenanceWindowProgress,
  ScheduledMaintenanceWindowStats,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/ScheduledMaintenanceEvents/View/Index";
import OnCallDutyPolicyEscalationRuleSchedule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "../../../Models/DatabaseModels/User";
import OneUptimeDate from "../../../Types/Date";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import Recurring from "../../../Types/Events/Recurring";
import EventInterval from "../../../Types/Events/EventInterval";
import RestrictionTimes from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import PositiveNumber from "../../../Types/PositiveNumber";
import PermissionUtil from "../../../UI/Utils/Permission";

const PROJECT_ID: string = "11994000-0000-4000-8000-000000000001";
const SCHEDULE_ID: ObjectID = new ObjectID(
  "11994000-0000-4000-8000-000000000002",
);
const POLICY_ID: string = "11994000-0000-4000-8000-000000000003";
const LAYER_ID: string = "11994000-0000-4000-8000-000000000004";
const ALICE_ID: string = "11994000-0000-4000-8000-000000000011";
const BOB_ID: string = "11994000-0000-4000-8000-000000000012";

function makeUser(id: string, name: string, email: string): User {
  const user: User = new User();
  user._id = id;
  user.name = new Name(name);
  user.email = new Email(email);
  return user;
}

function makeLayer(): OnCallDutyPolicyScheduleLayer {
  const layer: OnCallDutyPolicyScheduleLayer =
    new OnCallDutyPolicyScheduleLayer();
  layer._id = LAYER_ID;
  layer.name = "Primary Rotation";
  layer.order = 1;
  layer.startsAt = OneUptimeDate.addRemoveDays(
    OneUptimeDate.getCurrentDate(),
    -3,
  );
  layer.handOffTime = OneUptimeDate.addRemoveDays(
    OneUptimeDate.getCurrentDate(),
    -3,
  );
  layer.rotation = Recurring.fromJSON({
    _type: "Recurring",
    value: {
      intervalType: EventInterval.Day,
      intervalCount: new PositiveNumber(1).toJSON(),
    },
  });
  layer.restrictionTimes = RestrictionTimes.getDefault();
  return layer;
}

function makeLayerUser(
  user: User,
  order: number,
): OnCallDutyPolicyScheduleLayerUser {
  const lu: OnCallDutyPolicyScheduleLayerUser =
    new OnCallDutyPolicyScheduleLayerUser();
  lu._id = ObjectID.generate().toString();
  lu.onCallDutyPolicyScheduleLayerId = new ObjectID(LAYER_ID);
  lu.userId = new ObjectID(user._id!.toString());
  lu.user = user;
  lu.order = order;
  return lu;
}

describe("LayersPreview actionable calendar shift popovers (issue #11994)", () => {
  beforeEach(() => {
    lastOverrideModalProps = null;
    getListMock.mockReset();
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.ProjectOwner]);
    jest.spyOn(PermissionUtil, "getGlobalPermissions").mockReturnValue({
      globalPermissions: [Permission.ProjectOwner],
    } as any);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("clicking a shift event opens a LayeredPopover with Override this shift (pre-filled modal + refresh) and Highlight all shifts", async () => {
    const alice: User = makeUser(ALICE_ID, "Alice Chen", "alice@example.com");
    const bob: User = makeUser(BOB_ID, "Bob Singh", "bob@example.com");
    const layer: OnCallDutyPolicyScheduleLayer = makeLayer();

    const policyJoin: OnCallDutyPolicyEscalationRuleSchedule =
      new OnCallDutyPolicyEscalationRuleSchedule();
    policyJoin._id = ObjectID.generate().toString();
    policyJoin.onCallDutyPolicyId = new ObjectID(POLICY_ID);

    getListMock.mockImplementation(async (params: any): Promise<any> => {
      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        return { data: [policyJoin], count: 1, skip: 0, limit: 50 };
      }
      return { data: [], count: 0, skip: 0, limit: 50 };
    });

    render(
      <LayersPreview
        id="test-layers-preview"
        onCallDutyPolicyScheduleId={SCHEDULE_ID}
        layers={[layer]}
        allLayerUsers={{
          [LAYER_ID]: [makeLayerUser(alice, 1), makeLayerUser(bob, 2)],
        }}
        timezone="UTC"
      />,
    );

    const shiftButtons: Array<HTMLElement> = await screen.findAllByTestId(
      "layers-preview-calendar-event",
    );
    expect(shiftButtons.length).toBeGreaterThan(0);

    const aliceButton: HTMLElement =
      shiftButtons.find((btn: HTMLElement) => {
        return btn.getAttribute("data-user-id") === ALICE_ID;
      }) || shiftButtons[0]!;
    const targetUserId: string = aliceButton.getAttribute("data-user-id") || "";

    // Open popover and toggle highlight first.
    fireEvent.click(aliceButton);

    const popover: HTMLElement = await screen.findByTestId(
      "layers-preview-shift-popover",
    );
    fireEvent.click(
      within(popover).getByTestId("layers-preview-highlight-shift-button"),
    );

    const clearHighlightBtn: HTMLElement = await screen.findByTestId(
      "layers-preview-clear-highlight",
    );
    expect(clearHighlightBtn).toHaveTextContent("Clear highlight");
    fireEvent.click(clearHighlightBtn);
    expect(
      screen.queryByTestId("layers-preview-clear-highlight"),
    ).not.toBeInTheDocument();

    // Open popover again and click Override this shift.
    fireEvent.click(aliceButton);
    const secondPopover: HTMLElement = await screen.findByTestId(
      "layers-preview-shift-popover",
    );
    const overrideBtn: HTMLElement = within(secondPopover).getByTestId(
      "layers-preview-override-shift-button",
    );
    expect(overrideBtn).toHaveTextContent("Override this shift");

    fireEvent.click(overrideBtn);

    const modal: HTMLElement = await screen.findByTestId(
      "mock-layers-override-modal",
    );
    expect(modal).toHaveAttribute("data-away-user-id", targetUserId);
    // Cover of a shift is for its own schedule, not for the policy that pages it (issue #16273).
    expect(modal).toHaveAttribute("data-schedule-id", SCHEDULE_ID.toString());
    expect(modal).toHaveAttribute("data-policy-id", "");
    expect(modal.getAttribute("data-starts-at")).toBeTruthy();
    expect(modal.getAttribute("data-ends-at")).toBeTruthy();
    expect(lastOverrideModalProps?.["initialAwayUserId"]).toBe(targetUserId);

    const callsBeforeSave: number = getListMock.mock.calls.length;
    fireEvent.click(within(modal).getByTestId("mock-layers-override-save"));

    await waitFor(() => {
      expect(getListMock.mock.calls.length).toBeGreaterThan(callsBeforeSave);
    });
    expect(
      screen.queryByTestId("mock-layers-override-modal"),
    ).not.toBeInTheDocument();
  });
});

describe("ScheduledMaintenanceWindowStats live elapsed-vs-planned progress bar (issue #11994)", () => {
  afterEach(() => {
    cleanup();
  });

  const START: Date = new Date("2026-10-15T10:00:00.000Z");
  const END: Date = new Date("2026-10-15T12:00:00.000Z");

  test("getMaintenanceWindowProgress classifies normal, near-end (>=80%), overrunning (>100%), and invalid windows", () => {
    expect(
      getMaintenanceWindowProgress({
        startsAt: END,
        endsAt: START,
        now: START,
      }),
    ).toBeNull();

    const normal: MaintenanceWindowProgress = getMaintenanceWindowProgress({
      startsAt: START,
      endsAt: END,
      now: new Date("2026-10-15T11:00:00.000Z"),
    })!;
    expect(normal.percent).toBe(50);
    expect(normal.clampedPercent).toBe(50);
    expect(normal.tone).toBe("normal");

    const nearEnd: MaintenanceWindowProgress = getMaintenanceWindowProgress({
      startsAt: START,
      endsAt: END,
      now: new Date("2026-10-15T11:42:00.000Z"),
    })!;
    expect(nearEnd.percent).toBe(85);
    expect(nearEnd.tone).toBe("near-end");

    const overrunning: MaintenanceWindowProgress = getMaintenanceWindowProgress(
      {
        startsAt: START,
        endsAt: END,
        now: new Date("2026-10-15T12:30:00.000Z"),
      },
    )!;
    expect(overrunning.percent).toBe(125);
    expect(overrunning.clampedPercent).toBe(100);
    expect(overrunning.overrunMs).toBe(30 * 60 * 1000);
    expect(overrunning.tone).toBe("overrunning");
  });

  test("does not render progress bar when event is not ongoing", () => {
    render(
      <ScheduledMaintenanceWindowStats
        eventStartsAt={START}
        eventEndsAt={END}
        isOngoing={false}
        now={new Date("2026-10-15T11:00:00.000Z")}
      />,
    );

    expect(
      screen.queryByTestId("scheduled-maintenance-window-progress"),
    ).not.toBeInTheDocument();
  });

  test("renders normal indigo bar at 50% elapsed", () => {
    render(
      <ScheduledMaintenanceWindowStats
        eventStartsAt={START}
        eventEndsAt={END}
        isOngoing={true}
        now={new Date("2026-10-15T11:00:00.000Z")}
      />,
    );

    const container: HTMLElement = screen.getByTestId(
      "scheduled-maintenance-window-progress",
    );
    expect(container).toHaveAttribute("data-progress-tone", "normal");
    expect(container).toHaveTextContent("1 h of 2 h elapsed");
    expect(
      screen.getByTestId("scheduled-maintenance-window-progress-status"),
    ).toHaveTextContent("50% · 1 h remaining");
    expect(screen.getByRole("progressbar")).toHaveAttribute(
      "aria-valuenow",
      "50",
    );
    expect(
      screen.getByTestId("scheduled-maintenance-window-progress-fill")
        .className,
    ).toContain("bg-indigo-500");
  });

  test("turns amber when >= 80% through the planned window", () => {
    render(
      <ScheduledMaintenanceWindowStats
        eventStartsAt={START}
        eventEndsAt={END}
        isOngoing={true}
        now={new Date("2026-10-15T11:42:00.000Z")}
      />,
    );

    expect(
      screen.getByTestId("scheduled-maintenance-window-progress"),
    ).toHaveAttribute("data-progress-tone", "near-end");
    expect(
      screen.getByTestId("scheduled-maintenance-window-progress-fill")
        .className,
    ).toContain("bg-amber-500");
  });

  test("turns red and reports overrun duration when past planned end", () => {
    render(
      <ScheduledMaintenanceWindowStats
        eventStartsAt={START}
        eventEndsAt={END}
        isOngoing={true}
        now={new Date("2026-10-15T12:30:00.000Z")}
      />,
    );

    expect(
      screen.getByTestId("scheduled-maintenance-window-progress"),
    ).toHaveAttribute("data-progress-tone", "overrunning");
    expect(
      screen.getByTestId("scheduled-maintenance-window-progress-status"),
    ).toHaveTextContent("Overrunning by 30 min");
    expect(screen.getByRole("progressbar")).toHaveAttribute(
      "aria-valuenow",
      "100",
    );
    expect(
      screen.getByTestId("scheduled-maintenance-window-progress-fill")
        .className,
    ).toContain("bg-red-500");
  });
});
