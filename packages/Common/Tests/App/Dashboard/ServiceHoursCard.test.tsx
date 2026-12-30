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
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * THE HOURS AN SLO, OR A STATUS PAGE, IS MEASURED OVER, ON ITS SETTINGS
 * (#1599): one card with one line - around the clock, or its service hours -
 * and one dialog to change it.
 *
 * The real card, dialog and form are rendered; only the network, the
 * permissions and the signed-in user are stubbed.
 */

jest.mock("../../../UI/Utils/Permission", () => {
  const actualPermission: Record<string, unknown> = jest.requireActual(
    "../../../Types/Permission",
  ) as Record<string, unknown>;
  const PermissionEnum: Record<string, string> = actualPermission[
    "default"
  ] as Record<string, string>;
  const granted: Array<string> = [
    PermissionEnum["ProjectOwner"]!,
    PermissionEnum["User"]!,
    PermissionEnum["Public"]!,
  ];

  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return granted;
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: granted };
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
      getUserId: (): null => {
        return null;
      },
    },
  };
});

const getItemMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      getList: async (): Promise<unknown> => {
        return { data: [], count: 0, skip: 0, limit: 0 };
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return createOrUpdateMock(...args);
      },
      count: async (): Promise<number> => {
        return 0;
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

import ServiceHoursCard, {
  EDIT_SERVICE_HOURS,
  SERVICE_HOURS_CARD_DESCRIPTION,
  getServiceHoursFoldedItem,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ServiceHours/ServiceHoursCard";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import Timezone from "../../../Types/Timezone";
import ProjectUtil from "../../../UI/Utils/Project";
import { ServiceHoursOfRecord } from "../../../Utils/ServiceHours";

const SLO_ID: string = "1599a000-0000-4000-8000-000000000001";
const LONDON: string = Timezone.EuropeLondon;

const OFFICE: ServiceHoursOfRecord = {
  serviceHours: WorkingHours.fromRows({
    rows: [{ days: [0, 1, 2, 3, 4], from: "09:00", to: "17:00" }],
    timezone: LONDON,
  }),
  serviceHoursTimezone: LONDON,
};

const plain: (text: string | null | undefined) => string = (
  text: string | null | undefined,
): string => {
  return (text || "").replace(/[⁠⁨⁩]/g, "");
};

// What the server holds of the SLO, and what the dialog sent it.
let stored: ServiceHoursOfRecord = {};
let sent: Array<JSONObject> = [];

beforeEach(() => {
  stored = {};
  sent = [];

  getItemMock.mockReset();
  getItemMock.mockImplementation(async (): Promise<unknown> => {
    const slo: ServiceLevelObjective = new ServiceLevelObjective();
    slo._id = SLO_ID;
    Object.assign(slo, stored);
    return slo;
  });

  createOrUpdateMock.mockReset();
  createOrUpdateMock.mockImplementation(
    async (options: unknown): Promise<unknown> => {
      const model: BaseModel = (options as { model: BaseModel }).model;
      sent.push(BaseModel.toJSON(model, ServiceLevelObjective));
      return { data: model };
    },
  );

  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockImplementation(
    (): ObjectID => {
      return new ObjectID("1599a000-0000-4000-8000-0000000000ff");
    },
  );
  getJestSpyOn(OneUptimeDate, "getUserPrefers12HourFormat").mockReturnValue(
    false,
  );
  getJestSpyOn(OneUptimeDate, "getCurrentTimezone").mockReturnValue(
    Timezone.EuropeParis,
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

type OnRead = (record: ServiceHoursOfRecord) => void;

async function renderCard(onRead?: OnRead): Promise<HTMLElement> {
  await act(async (): Promise<void> => {
    render(
      <ServiceHoursCard<ServiceLevelObjective>
        modelType={ServiceLevelObjective}
        modelId={new ObjectID(SLO_ID)}
        name="SLO Service Hours"
        onRead={onRead}
      />,
    );
  });

  return await screen.findByTestId("service-hours-shown");
}

async function openDialog(): Promise<HTMLElement> {
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: EDIT_SERVICE_HOURS }));
  });

  const dialog: HTMLElement = await screen.findByRole("dialog");

  await waitFor(() => {
    expect(
      within(dialog).getByRole("radio", { name: "Around the clock" }),
    ).toBeInTheDocument();
  });

  return dialog;
}

async function pick(dialog: HTMLElement, name: string): Promise<void> {
  await act(async () => {
    fireEvent.click(within(dialog).getByRole("radio", { name: name }));
  });
}

async function save(dialog: HTMLElement): Promise<void> {
  await act(async () => {
    fireEvent.click(within(dialog).getByTestId("modal-footer-submit-button"));
  });
}

describe("the card", () => {
  test("says that an SLO without service hours is measured around the clock", async () => {
    const shown: HTMLElement = await renderCard();

    expect(screen.getByText(SERVICE_HOURS_CARD_DESCRIPTION)).toBeVisible();
    expect(shown).toHaveTextContent(
      "Around the clockEvery hour of every day counts.",
    );
  });

  test("says the hours, their zone, and that holidays are left out", async () => {
    stored = {
      ...OFFICE,
      serviceHoursHolidayCalendarId: new ObjectID(
        "1599a000-0000-4000-8000-000000000002",
      ),
    };
    const read: Array<ServiceHoursOfRecord> = [];
    const shown: HTMLElement = await renderCard(
      (record: ServiceHoursOfRecord): void => {
        read.push(record);
      },
    );

    expect(plain(shown.textContent)).toBe(
      "Mon–Fri 09:00–17:00 (Europe/London), except on holidays" +
        "Nothing outside them counts, good or bad. Checks, incidents and alerts go on around the clock.",
    );
    // For the fold it is in, which names them.
    expect(read[read.length - 1]?.serviceHoursTimezone).toBe(LONDON);
    const select: Record<string, unknown> = (
      getItemMock.mock.calls[0]![0] as { select: Record<string, unknown> }
    ).select;
    expect(select).toMatchObject({
      serviceHours: true,
      serviceHoursTimezone: true,
      serviceHoursHolidayCalendarId: true,
    });
  });

  test("a fold names it with its hours, and by its name alone around the clock", () => {
    const folded: (record: ServiceHoursOfRecord | null) => JSONObject = (
      record: ServiceHoursOfRecord | null,
    ): JSONObject => {
      const { isSet, value } = getServiceHoursFoldedItem(record);
      return { isSet: Boolean(isSet), value: plain(value as string) };
    };

    expect(folded(OFFICE)).toEqual({
      isSet: true,
      value: "Mon–Fri 09:00–17:00",
    });
    expect(folded({})).toEqual({ isSet: false, value: "" });
    expect(folded(null)).toEqual({ isSet: false, value: "" });
  });
});

describe("its dialog", () => {
  test("around the clock asks for nothing else; service hours for their zone and holidays", async () => {
    await renderCard();
    const dialog: HTMLElement = await openDialog();

    expect(
      within(dialog).getByRole("radio", { name: "Around the clock" }),
    ).toBeChecked();
    expect(within(dialog).queryByText("Service Hours Timezone")).toBeNull();
    expect(within(dialog).queryByText("Holidays")).toBeNull();

    await pick(dialog, "Only during service hours");
    expect(
      await within(dialog).findByText("Service Hours Timezone"),
    ).toBeVisible();
    expect(within(dialog).getByText("Holidays")).toBeVisible();

    await save(dialog);
    await waitFor(() => {
      expect(sent).toHaveLength(1);
    });
    // Monday to Friday, nine to five, where the reader is.
    expect(sent[0]!["serviceHoursTimezone"]).toBe(Timezone.EuropeParis);
    expect(
      WorkingHours.toRows({
        hours: sent[0]!["serviceHours"] as JSONObject,
        timezone: Timezone.EuropeParis,
      }),
    ).toEqual([{ days: [0, 1, 2, 3, 4], from: "09:00", to: "17:00" }]);
  });

  test("going back to around the clock removes the hours", async () => {
    stored = OFFICE;
    await renderCard();
    const dialog: HTMLElement = await openDialog();

    await pick(dialog, "Around the clock");
    await waitFor(() => {
      expect(within(dialog).queryByText("Service Hours Timezone")).toBeNull();
    });
    await save(dialog);
    await waitFor(() => {
      expect(sent).toHaveLength(1);
    });
    expect(sent[0]!["serviceHours"]).toBeNull();
  });

  test("a row without a day is refused where it is, and nothing is sent", async () => {
    stored = {
      serviceHours: WorkingHours.fromRows({
        rows: [
          { days: [0, 1, 2, 3, 4, 5], from: "08:00", to: "20:00" },
          { days: [6], from: "09:00", to: "19:00" },
        ],
        timezone: LONDON,
      }),
      serviceHoursTimezone: LONDON,
    };
    await renderCard();
    const dialog: HTMLElement = await openDialog();
    const sunday: HTMLElement = within(dialog).getByTestId("service-hours-1");

    await act(async () => {
      fireEvent.click(within(sunday).getByRole("button", { name: "Sunday" }));
    });
    await save(dialog);

    expect(
      await within(sunday).findByText("Pick at least one day."),
    ).toBeVisible();
    expect(sent).toHaveLength(0);
  });
});
