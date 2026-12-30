import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";
import HolidayCalendar from "Common/Models/DatabaseModels/HolidayCalendar";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import OneUptimeDate from "Common/Types/Date";
import RestrictionTimes from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import WorkingHours, {
  SimpleWorkingHours,
} from "Common/Types/OnCallDutyPolicy/WorkingHours";
import Timezone from "Common/Types/Timezone";
import { ModelField } from "Common/UI/Components/Forms/ModelForm";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  getServiceHoursFoldedValue,
  getServiceHoursFormFields,
  getServiceHoursProblem,
} from "../../FeatureSet/Dashboard/src/Components/ServiceHours/ServiceHoursFormFields";

/*
 * THE HOURS AN SLO OR A STATUS PAGE IS MEASURED OVER, AS THEIR FORMS ASK FOR
 * THEM (#1599): the hours, and only while there are any the time zone they are
 * in and the holidays they leave out. Picking hours is enough to save them -
 * they are in the zone they were shown in - and another zone keeps them on
 * the clock: 09:00 in London becomes 09:00 in Paris.
 */

type Values = FormValues<ServiceLevelObjective>;

const LONDON: string = Timezone.EuropeLondon;
const PARIS: string = Timezone.EuropeParis;

const OFFICE: SimpleWorkingHours = {
  days: [0, 1, 2, 3, 4],
  from: "09:00",
  to: "17:00",
};

const [HOURS, ZONE, HOLIDAYS] =
  getServiceHoursFormFields<ServiceLevelObjective>() as [
    ModelField<ServiceLevelObjective>,
    ModelField<ServiceLevelObjective>,
    ModelField<ServiceLevelObjective>,
  ];

const office: (timezone: string) => RestrictionTimes = (
  timezone: string,
): RestrictionTimes => {
  return WorkingHours.fromRows({ rows: [OFFICE], timezone });
};

const form: (values: Record<string, unknown>) => Values = (
  values: Record<string, unknown>,
): Values => {
  return values as unknown as Values;
};

// What the form holds once `field` has been given `value`.
const change: (
  field: ModelField<ServiceLevelObjective>,
  value: unknown,
  values: Record<string, unknown>,
) => Record<string, unknown> = (
  field: ModelField<ServiceLevelObjective>,
  value: unknown,
  values: Record<string, unknown>,
): Record<string, unknown> => {
  let held: Record<string, unknown> = values;

  field.onChange!(value, form(values), (next: Values): void => {
    held = next as unknown as Record<string, unknown>;
  });

  // As FormField does: the handler first, then the field's own value.
  return { ...held, [Object.keys(field.field!)[0]!]: value };
};

let spies: Array<{ mockRestore: () => void }> = [];

beforeEach(() => {
  spies = [
    jest
      .spyOn(OneUptimeDate, "getCurrentTimezone")
      .mockReturnValue(Timezone.EuropeParis),
    jest
      .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
      .mockReturnValue(false),
  ];
});

afterEach(() => {
  for (const spy of spies) {
    spy.mockRestore();
  }
});

describe("the fields", () => {
  test("around the clock needs no more; hours ask for their zone, and offer holidays", () => {
    const aroundTheClock: Values = form({ serviceHours: null });
    const during: Values = form({ serviceHours: office(LONDON) });

    expect(HOURS.showIf).toBeUndefined();
    expect(HOURS.required).toBe(false);

    for (const field of [ZONE, HOLIDAYS]) {
      expect(field.showIf!(aroundTheClock)).toBe(false);
      expect(field.showIf!(during)).toBe(true);
    }

    const isZoneRequired: (values: Values) => boolean = ZONE.required as (
      values: Values,
    ) => boolean;
    expect(isZoneRequired(aroundTheClock)).toBe(false);
    expect(isZoneRequired(during)).toBe(true);
    expect(HOLIDAYS.required).toBe(false);
    expect(HOLIDAYS.fieldType).toBe(FormFieldSchemaType.Dropdown);
    expect(HOLIDAYS.dropdownModal?.type).toBe(HolidayCalendar);
  });

  test("each is told to a folded section by the hours alone", () => {
    const during: Values = form({
      serviceHours: office(LONDON),
      serviceHoursTimezone: LONDON,
      serviceHoursHolidayCalendar: "calendar",
    });
    const listed: Array<boolean> = [HOURS, ZONE, HOLIDAYS].map(
      (field: ModelField<ServiceLevelObjective>): boolean => {
        return Boolean(field.isListedWhileFolded!(during));
      },
    );

    expect(listed).toEqual([true, false, false]);
    expect(HOURS.isListedWhileFolded!(form({}))).toBe(false);
  });
});

describe("picking hours", () => {
  test("names the zone they were shown in, the reader's own", () => {
    const hours: RestrictionTimes = office(PARIS);

    expect(change(HOURS, hours, { name: "Checkout" })).toEqual({
      name: "Checkout",
      serviceHours: hours,
      serviceHoursTimezone: PARIS,
    });
    // A zone the record kept, though nobody knows it any more, is replaced.
    expect(
      change(HOURS, hours, { serviceHoursTimezone: "Mars/Olympus" })[
        "serviceHoursTimezone"
      ],
    ).toBe(PARIS);
  });

  test("keeps the zone that was picked, and around the clock names none", () => {
    expect(
      change(HOURS, office(LONDON), { serviceHoursTimezone: LONDON })[
        "serviceHoursTimezone"
      ],
    ).toBe(LONDON);
    expect(change(HOURS, null, { name: "Checkout" })).toEqual({
      name: "Checkout",
      serviceHours: null,
    });
  });
});

describe("picking another zone", () => {
  test("keeps the hours on the clock", () => {
    const held: Record<string, unknown> = change(ZONE, PARIS, {
      serviceHours: office(LONDON),
      serviceHoursTimezone: LONDON,
    });

    expect(held["serviceHoursTimezone"]).toBe(PARIS);
    expect(
      WorkingHours.toRows({
        hours: held["serviceHours"] as RestrictionTimes,
        timezone: PARIS,
      }),
    ).toEqual([OFFICE]);
  });

  test("changes nothing of an SLO that has no hours", () => {
    expect(change(ZONE, PARIS, { serviceHours: null })).toEqual({
      serviceHours: null,
      serviceHoursTimezone: PARIS,
    });
  });
});

describe("what the form says", () => {
  test("hours without a day are refused, and nothing else is", () => {
    const noDay: RestrictionTimes = WorkingHours.fromRows({
      rows: [{ ...OFFICE, days: [] }],
      timezone: LONDON,
    });

    expect(
      getServiceHoursProblem({
        serviceHours: noDay,
        serviceHoursTimezone: LONDON,
      }),
    ).toBe("Pick at least one day.");
    expect(HOURS.customValidation).toBe(getServiceHoursProblem);

    for (const values of [
      {},
      { serviceHours: null, serviceHoursTimezone: LONDON },
      { serviceHours: office(LONDON), serviceHoursTimezone: LONDON },
      // Shown, and saved, in the reader's own zone.
      { serviceHours: office(PARIS) },
    ]) {
      expect(getServiceHoursProblem(values)).toBeNull();
    }
  });

  test("folded, it names the hours and that holidays are left out", () => {
    const plain: (value: string | null) => string | null = (
      value: string | null,
    ): string | null => {
      return value === null ? null : value.replace(/⁠/g, "");
    };

    expect(
      plain(
        getServiceHoursFoldedValue({
          serviceHours: office(LONDON),
          serviceHoursTimezone: LONDON,
        }),
      ),
    ).toBe("Mon–Fri 09:00–17:00");
    expect(
      plain(
        getServiceHoursFoldedValue({
          serviceHours: office(LONDON),
          serviceHoursTimezone: LONDON,
          serviceHoursHolidayCalendar: "calendar",
        }),
      ),
    ).toBe("Mon–Fri 09:00–17:00, except on holidays");
    expect(getServiceHoursFoldedValue({ serviceHours: null })).toBeNull();
  });
});

/*
 * The fields are a plain module: App has no react (FeatureSetImportsStayReact
 * Free). What draws the hours hands itself over as it loads.
 */
describe("the control that draws the hours", () => {
  const DASHBOARD_SOURCE: string = path.join(
    __dirname,
    "../../FeatureSet/Dashboard/src",
  );

  const read: (file: string) => string = (file: string): string => {
    return fs.readFileSync(path.join(DASHBOARD_SOURCE, file), "utf8");
  };

  // Every component below `directory`, by its path from there.
  const components: (directory: string) => Array<string> = (
    directory: string,
  ): Array<string> => {
    return fs
      .readdirSync(path.join(DASHBOARD_SOURCE, directory), {
        withFileTypes: true,
      })
      .flatMap((entry: fs.Dirent): Array<string> => {
        const file: string = path.join(directory, entry.name);

        if (entry.isDirectory()) {
          return components(file);
        }

        return entry.name.endsWith(".tsx") ? [file] : [];
      });
  };

  test("is handed over by ServiceHoursPicker as it loads", () => {
    expect(read("Components/ServiceHours/ServiceHoursPicker.tsx")).toContain(
      "setServiceHoursElement(draw);",
    );
    expect(() => {
      HOURS.getCustomElement!(form({}), {} as CustomElementProps);
    }).toThrow("load Components/ServiceHours/ServiceHoursPicker");
  });

  test("is loaded by every component that shows the SLO form or these fields", () => {
    const SHOWS_THEM: RegExp =
      /\b(getSloFormFields|getServiceHoursFormFields)(<\w+>)?\(/;
    const LOADS_IT: RegExp =
      /^import "[./]+(Components\/ServiceHours\/)?ServiceHoursPicker";$/m;
    const showing: Array<string> = [
      ...components("Pages"),
      ...components("Components"),
    ].filter((file: string): boolean => {
      return SHOWS_THEM.test(read(file));
    });

    expect(showing.sort()).toEqual([
      "Components/ServiceHours/ServiceHoursCard.tsx",
      "Pages/Monitor/View/Slos.tsx",
      "Pages/Service/View/Slos.tsx",
      "Pages/Slo/Slos.tsx",
    ]);

    for (const file of showing) {
      expect({ file, loadsIt: LOADS_IT.test(read(file)) }).toEqual({
        file,
        loadsIt: true,
      });
    }
  });
});
