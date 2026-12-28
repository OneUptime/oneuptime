import "@testing-library/jest-dom";
import { cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement, ReactNode } from "react";
import { MemoryRouter } from "react-router-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import User from "../../../Models/DatabaseModels/User";
import Route from "../../../Types/API/Route";
import OneUptimeDate from "../../../Types/Date";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE SCHEDULES LIST TELLS OFF HOURS FROM A SCHEDULE NOBODY IS ON CALL IN
 * (#12654).
 *
 * Its "On-Call Now" column says who is on call in each schedule, and an
 * amber "No one on call" where nobody is. A schedule that covers only its
 * layers' active hours, outside them, has nobody on call and nobody is
 * meant to be: the column says "Off hours", plainly, and when the on-call
 * hours begin - as its roster has them (rosterOffHoursUntil), which the
 * list reads with the schedules. Once that moment has passed, nobody on
 * call is said in amber again.
 *
 * The page is the real one; the table is a recorder of what it is given.
 */

interface CapturedColumn {
  title: string;
  getElement?: ((item: OnCallDutyPolicySchedule) => ReactElement) | undefined;
}

interface CapturedTableProps {
  columns: Array<CapturedColumn>;
  selectMoreFields: Record<string, unknown>;
}

let capturedTableProps: CapturedTableProps | null = null;

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: CapturedTableProps): ReactElement => {
      capturedTableProps = props;
      return <div data-testid="schedules-table" />;
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Billing/PlanLeftoverPage",
  () => {
    return {
      __esModule: true,
      default: (props: { children: ReactNode }): ReactElement => {
        return <>{props.children}</>;
      },
    };
  },
);

jest.mock("../../../UI/Components/BulkUpdate/BulkLabelActions", () => {
  return {
    __esModule: true,
    default: () => {
      return { bulkActions: [], modals: null };
    },
  };
});

jest.mock("../../../UI/Components/BulkUpdate/BulkOwnerActions", () => {
  return {
    __esModule: true,
    default: () => {
      return { rowActions: [], bulkActions: [], modals: null };
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return [];
      },
      getProjectPermissions: (): Array<Permission> => {
        return [];
      },
      getGlobalPermissions: (): Array<Permission> => {
        return [];
      },
    },
  };
});

import OnCallDutySchedulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedules";

const PROJECT_ID: ObjectID = new ObjectID(
  "7d3c1a2b-4e5f-4a6b-8c7d-9e0f1a2b3c4d",
);

beforeEach(() => {
  capturedTableProps = null;
  getListMock.mockReset();
  getListMock.mockImplementation(() => {
    return Promise.resolve({ data: [], count: 0, skip: 0, limit: 50 });
  });
});

afterEach(() => {
  cleanup();
});

function renderPage(): void {
  render(
    <MemoryRouter>
      <OnCallDutySchedulesPage
        pageRoute={
          new Route(
            `/dashboard/${PROJECT_ID.toString()}/on-call-duty/schedules`,
          )
        }
        currentProject={null}
        hasPaymentMethod={false}
      />
    </MemoryRouter>,
  );
}

function onCallNowColumn(): CapturedColumn {
  expect(capturedTableProps).not.toBeNull();

  const column: CapturedColumn | undefined = capturedTableProps!.columns.find(
    (each: CapturedColumn): boolean => {
      return each.title === "On-Call Now";
    },
  );

  expect(column?.getElement).toBeDefined();

  return column!;
}

function hoursFromNow(hours: number): Date {
  return OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), hours);
}

function schedule(data: {
  onCall?: User | undefined;
  offHoursUntil?: Date | undefined;
  nextStartAt?: Date | undefined;
}): OnCallDutyPolicySchedule {
  const item: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
  item._id = ObjectID.generate().toString();
  item.name = "Office hours";

  if (data.onCall) {
    item.currentUserOnRoster = data.onCall;
  }

  if (data.offHoursUntil) {
    item.rosterOffHoursUntil = data.offHoursUntil;
  }

  if (data.nextStartAt) {
    item.rosterNextStartAt = data.nextStartAt;
    const next: User = new User();
    next._id = ObjectID.generate().toString();
    next.name = new Name("Bob Rivera");
    item.nextUserOnRoster = next;
  }

  return item;
}

function renderCell(item: OnCallDutyPolicySchedule): void {
  render(<div data-testid="cell">{onCallNowColumn().getElement!(item)}</div>);
}

describe("the schedules list's On-Call Now", () => {
  test("reads when each schedule's off hours end, with the schedules", () => {
    renderPage();

    expect(capturedTableProps!.selectMoreFields["rosterOffHoursUntil"]).toBe(
      true,
    );
  });

  test("REGRESSION (#12654): a schedule in its off hours says so plainly, and when the hours begin", () => {
    renderPage();

    const begins: Date = hoursFromNow(10);

    renderCell(schedule({ offHoursUntil: begins, nextStartAt: begins }));

    const cell: HTMLElement = screen.getByTestId("schedule-off-hours-now");

    expect(cell).toHaveTextContent("Off hours");
    expect(cell).toHaveTextContent(
      `On-call hours begin ${OneUptimeDate.getDateAsLocalFormattedString(begins)}`,
    );
    expect(screen.getByTestId("cell")).not.toHaveTextContent("No one on call");
  });

  test("a schedule nobody is on call in - inside its hours, or around the clock - is still said in amber", () => {
    renderPage();

    renderCell(schedule({ nextStartAt: hoursFromNow(2) }));

    expect(screen.getByTestId("cell")).toHaveTextContent("No one on call");
    expect(screen.getByTestId("cell")).toHaveTextContent("Resumes");
    expect(screen.queryByTestId("schedule-off-hours-now")).toBeNull();
  });

  test("once the moment its roster gives has passed, nobody on call is said in amber again", () => {
    renderPage();

    renderCell(schedule({ offHoursUntil: hoursFromNow(-1) }));

    expect(screen.getByTestId("cell")).toHaveTextContent("No one on call");
    expect(screen.queryByTestId("schedule-off-hours-now")).toBeNull();
  });

  test("somebody on call is who it shows, whatever the roster says", () => {
    renderPage();

    const alice: User = new User();
    alice._id = ObjectID.generate().toString();
    alice.name = new Name("Alice Andersson");

    renderCell(schedule({ onCall: alice, offHoursUntil: hoursFromNow(10) }));

    expect(screen.getByTestId("cell")).toHaveTextContent("Alice Andersson");
    expect(screen.queryByTestId("schedule-off-hours-now")).toBeNull();
  });
});
