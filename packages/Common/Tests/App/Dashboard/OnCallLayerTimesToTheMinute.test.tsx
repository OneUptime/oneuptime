/** @timezone Asia/Kolkata */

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
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import LayerConfigForm, {
  LayerConfigValidationErrors,
  validateLayerConfig,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerConfigForm";
import { getGlobalTranslator } from "../../../UI/Utils/TranslateTemplate";
import LayerDateTimeFieldElement from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerDateTimeFieldElement";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OneUptimeDate, { Moment } from "../../../Types/Date";
import Recurring from "../../../Types/Events/Recurring";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import RestrictionTimes from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import { getPagedTimezone } from "../../../Types/OnCallDutyPolicy/ScheduleTimezone";
import Permission from "../../../Types/Permission";
import Timezone from "../../../Types/Timezone";

/*
 * A LAYER'S ROTATION STARTS AT AND FIRST HAND-OFF TIME, TO THE MINUTE
 * (issue #7593).
 *
 * A layer added at 08:00:17 showed "Rotation starts at 11/11/2026 08:00:17"
 * and the browser's picker asked for the seconds. Both fields now show and
 * take hours and minutes. A layer saved with seconds reads 08:00 and is
 * saved as it was until the person picks another time: no stored time
 * moves because a form was opened and saved.
 *
 * The settings zone (New York), the browser zone (India, see the docblock)
 * and the schedule zone (Singapore) all differ, so a time read or written in
 * the wrong one cannot pass.
 */

const SETTINGS_ZONE: Timezone = Timezone.AmericaNew_York;
const SCHEDULE_TIMEZONE: string = "Asia/Singapore";
const LAYER_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");

interface SaveRequest {
  model: BaseModel;
  modelType: { new (): BaseModel };
}

let savedRequests: Array<SaveRequest> = [];
let loadedLayer: BaseModel | null = null;

/*
 * Keep the real form, fields, validation, model metadata and serialization.
 * Only the network boundary and the signed-in user's environment are replaced.
 */
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: async (): Promise<BaseModel | null> => {
        return loadedLayer;
      },
      createOrUpdate: async (
        request: SaveRequest,
      ): Promise<{ data: JSONObject }> => {
        savedRequests.push(request);
        return { data: {} };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return [Permission.ProjectOwner];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<Permission> } => {
        return { globalPermissions: [Permission.ProjectOwner] };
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

// An instant given as a wall clock in the schedule's zone, to the second.
function inSchedule(wallClock: string): Date {
  return Moment.tz(
    wallClock,
    "YYYY-MM-DD HH:mm:ss",
    SCHEDULE_TIMEZONE,
  ).toDate();
}

// What an instant reads in the schedule's zone, to the second.
function wallClockInSchedule(date: Date | undefined): string {
  return Moment.tz(date, SCHEDULE_TIMEZONE).format("YYYY-MM-DD HH:mm:ss");
}

const SAVED_START: Date = inSchedule("2026-09-01 08:00:17");
const SAVED_HAND_OFF: Date = inSchedule("2026-09-02 08:00:17");

async function renderLayerForm(
  times: { startsAt: Date; handOffTime: Date } = {
    startsAt: SAVED_START,
    handOffTime: SAVED_HAND_OFF,
  },
  onLayerChange: MockFunction = getJestMockFunction(),
): Promise<OnCallDutyPolicyScheduleLayer> {
  const response: JSONObject = JSON.parse(
    JSON.stringify(
      JSONFunctions.serialize({
        _id: LAYER_ID.toString(),
        name: "Weekday Primary",
        startsAt: times.startsAt,
        handOffTime: times.handOffTime,
        rotation: Recurring.getDefault(),
        restrictionTimes: RestrictionTimes.getDefault(),
      } as JSONObject),
    ),
  );

  const layer: OnCallDutyPolicyScheduleLayer = BaseModel.fromJSONObject(
    JSONFunctions.deserialize(response),
    OnCallDutyPolicyScheduleLayer,
  ) as OnCallDutyPolicyScheduleLayer;

  await act(async (): Promise<void> => {
    render(
      <LayerConfigForm
        layer={layer}
        timezone={SCHEDULE_TIMEZONE}
        onLayerChange={onLayerChange}
      />,
    );
  });

  await screen.findByText("Layer name");
  return layer;
}

async function openMoreFields(): Promise<void> {
  const fold: HTMLElement = await screen.findByRole("button", {
    name: "More fields",
  });
  await act(async (): Promise<void> => {
    fireEvent.click(fold);
  });
}

function timeField(name: string): HTMLInputElement {
  return screen.getByLabelText<HTMLInputElement>(name);
}

beforeEach(() => {
  savedRequests = [];
  loadedLayer = null;
  window.localStorage.clear();
  OneUptimeDate.setUserTimezone(SETTINGS_ZONE);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  OneUptimeDate.setUserTimezone(null);
});

describe("a layer's times in its edit form", () => {
  test("the test really does run with three different zones", () => {
    expect(OneUptimeDate.getCurrentTimezone()).toBe(SETTINGS_ZONE);
    expect(new Date(2026, 8, 1, 9, 0, 0).getTimezoneOffset()).toBe(-330);
  });

  test("Effective from saved with seconds reads to the minute, in the schedule's zone", async () => {
    await renderLayerForm();
    await openMoreFields();

    expect(
      screen.getByTestId<HTMLInputElement>("layer-effective-from").value,
    ).toBe("2026-09-01T08:00");
  });

  test("Effective from does not ask for seconds", async () => {
    await renderLayerForm();
    await openMoreFields();

    const field: HTMLInputElement = screen.getByTestId<HTMLInputElement>(
      "layer-effective-from",
    );
    expect(field).toHaveAttribute("type", "datetime-local");
    expect(field).not.toHaveAttribute("step");
  });

  test("untouched layer keeps the exact times it was saved with, seconds and all", async () => {
    const onLayerChange: MockFunction = getJestMockFunction();
    const layer: OnCallDutyPolicyScheduleLayer = await renderLayerForm(
      undefined,
      onLayerChange,
    );

    expect(onLayerChange).not.toHaveBeenCalled();
    expect(wallClockInSchedule(layer.startsAt)).toBe("2026-09-01 08:00:17");
    expect(wallClockInSchedule(layer.handOffTime)).toBe("2026-09-02 08:00:17");
  });

  test("picking Effective from saves on the minute in the schedule's zone and keeps handoff >= startsAt", async () => {
    const onLayerChange: MockFunction = getJestMockFunction();
    await renderLayerForm(undefined, onLayerChange);
    await openMoreFields();

    fireEvent.change(screen.getByTestId("layer-effective-from"), {
      target: { value: "2026-09-01T09:30" },
    });

    expect(onLayerChange).toHaveBeenCalledTimes(1);
    const updated: OnCallDutyPolicyScheduleLayer = onLayerChange.mock
      .calls[0]![0] as OnCallDutyPolicyScheduleLayer;
    expect(wallClockInSchedule(updated.startsAt)).toBe("2026-09-01 09:30:00");
    expect(wallClockInSchedule(updated.handOffTime)).toBe(
      "2026-09-02 08:00:17",
    );
  });

  test("moving Effective from after saved handoff automatically advances handoff >= startsAt", async () => {
    const onLayerChange: MockFunction = getJestMockFunction();
    await renderLayerForm(undefined, onLayerChange);
    await openMoreFields();

    // Move Effective from to 2026-09-05 10:00 — after the saved 2026-09-02 08:00 handoff.
    fireEvent.change(screen.getByTestId("layer-effective-from"), {
      target: { value: "2026-09-05T10:00" },
    });

    expect(onLayerChange).toHaveBeenCalledTimes(1);
    const updated: OnCallDutyPolicyScheduleLayer = onLayerChange.mock
      .calls[0]![0] as OnCallDutyPolicyScheduleLayer;
    expect(updated.handOffTime!.getTime()).toBeGreaterThanOrEqual(
      updated.startsAt!.getTime(),
    );
    expect(
      validateLayerConfig(updated, getGlobalTranslator()).handOffTime,
    ).toBeUndefined();
  });

  test("validateLayerConfig still refuses a hand-off a minute before the start", () => {
    const invalid: OnCallDutyPolicyScheduleLayer =
      new OnCallDutyPolicyScheduleLayer();
    invalid.name = "Primary";
    invalid.startsAt = inSchedule("2026-09-01 08:00:17");
    invalid.handOffTime = inSchedule("2026-09-01 07:59:00");

    const errors: LayerConfigValidationErrors = validateLayerConfig(
      invalid,
      getGlobalTranslator(),
    );
    expect(errors.handOffTime).toBe(
      "The first hand-off time must be at or after the rotation start.",
    );
  });
});

describe("the layer's date and time field on its own", () => {
  test("is named by the form's label", () => {
    render(
      <>
        <span id="rotation-label">Rotation starts at</span>
        <LayerDateTimeFieldElement
          ariaLabelledby="rotation-label"
          value={SAVED_START}
          timezone={SCHEDULE_TIMEZONE}
        />
      </>,
    );

    expect(timeField("Rotation starts at").value).toBe("2026-09-01T08:00");
  });

  test("hands back nothing until a time is picked, and then that minute in the schedule's zone", () => {
    const onChange: MockFunction = getJestMockFunction();

    render(
      <LayerDateTimeFieldElement
        dataTestId="rotation-start"
        value={SAVED_START}
        timezone={SCHEDULE_TIMEZONE}
        onChange={onChange}
      />,
    );

    expect(onChange).not.toHaveBeenCalled();

    // The minute it already reads is no change: the browser sends none.
    fireEvent.change(screen.getByTestId("rotation-start"), {
      target: { value: "2026-09-01T08:00" },
    });

    expect(onChange).not.toHaveBeenCalled();

    fireEvent.change(screen.getByTestId("rotation-start"), {
      target: { value: "2026-09-01T08:05" },
    });

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(wallClockInSchedule(onChange.mock.calls[0]![0] as Date)).toBe(
      "2026-09-01 08:05:00",
    );
  });

  test("in a quarter-hour zone too: Kathmandu's 08:00:17 reads 08:00, and 09:15 is saved as 09:15:00", () => {
    const onChange: MockFunction = getJestMockFunction();
    const kathmandu: string = "Asia/Kathmandu";

    render(
      <LayerDateTimeFieldElement
        dataTestId="rotation-start"
        value={Moment.tz(
          "2026-09-01 08:00:17",
          "YYYY-MM-DD HH:mm:ss",
          kathmandu,
        ).toDate()}
        timezone={kathmandu}
        onChange={onChange}
      />,
    );

    expect(screen.getByTestId<HTMLInputElement>("rotation-start").value).toBe(
      "2026-09-01T08:00",
    );

    fireEvent.change(screen.getByTestId("rotation-start"), {
      target: { value: "2026-09-01T09:15" },
    });

    expect(
      Moment.tz(onChange.mock.calls[0]![0] as Date, kathmandu).format(
        "YYYY-MM-DD HH:mm:ss",
      ),
    ).toBe("2026-09-01 09:15:00");
  });

  test("with no schedule zone, it reads UTC's clock, to the minute", () => {
    render(
      <LayerDateTimeFieldElement
        dataTestId="rotation-start"
        value={new Date("2026-09-01T12:00:17.000Z")}
        timezone={getPagedTimezone(undefined)}
      />,
    );

    expect(screen.getByTestId<HTMLInputElement>("rotation-start").value).toBe(
      "2026-09-01T12:00",
    );
  });
});
