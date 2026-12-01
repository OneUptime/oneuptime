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
import { cleanup, render, screen } from "@testing-library/react";
import * as React from "react";
import UserProfileOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/Global/UserProfile/Index";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import User from "../../../Models/DatabaseModels/User";
import Route from "../../../Types/API/Route";
import OneUptimeDate from "../../../Types/Date";
import {
  forgetRememberedDateTexts,
  setDateDisplayLanguage,
} from "../../../Types/DateLanguage";
import ObjectID from "../../../Types/ObjectID";
import { ClockFormat } from "../../../Types/UserClock";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import { DropdownOption } from "../../../UI/Components/Dropdown/Dropdown";
import UserUtil from "../../../UI/Utils/User";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

/*
 * THE TIME FORMAT ON USER PROFILE (#10304).
 *
 * Basic Info's edit dialog offers a person their own 12- or 24-hour clock,
 * right after their time zone and before their language: Automatic (the
 * browser's clock) as its empty value, and each clock named with the time
 * it writes, in the reader's language - "12-hour (5:14 PM)" and "24-hour
 * (17:14)" in English, "12 Stunden (5:14 PM)" and "24 Stunden (17:14)" in
 * German. The card says the clock they chose, or Automatic. Saved, every
 * time the Dashboard writes is on it at once; cleared, on the browser's.
 */

// The reader's language: read by the Translation stub below.
let mockReaderLanguage: string = "en";

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      const locales: {
        readDashboardLocale: (language: string) => Record<string, string>;
      } = jest.requireActual("../../Helpers/DashboardLocales") as {
        readDashboardLocale: (language: string) => Record<string, string>;
      };
      const words: Record<string, string> =
        mockReaderLanguage === "en"
          ? {}
          : locales.readDashboardLocale(mockReaderLanguage);

      return {
        translateString: (value: string | undefined): string | undefined => {
          return value === undefined ? value : words[value] || value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
        language: mockReaderLanguage,
      };
    },
  };
});

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string): string => {
          return key;
        },
        i18n: {
          language: mockReaderLanguage,
          resolvedLanguage: mockReaderLanguage,
        },
      };
    },
  };
});

// What the Basic Info card is handed, as the page hands it.
interface BasicInfoProps {
  cardProps: { title: string; description: string };
  formFields: Array<{
    field: Record<string, boolean>;
    fieldType: FormFieldSchemaType;
    title: string;
    description?: string;
    placeholder?: string;
    required?: boolean;
    dropdownOptions?: Array<DropdownOption>;
  }>;
  modelDetailProps: {
    fields: Array<{
      field: Record<string, boolean>;
      title: string;
      getElement?: (user: User) => React.ReactElement;
    }>;
  };
  onSaveSuccess: (user: User) => void;
}

let mockBasicInfo: BasicInfoProps | null = null;

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: unknown): React.ReactElement => {
      mockBasicInfo = props as BasicInfoProps;
      return <section data-testid="basic-info">Basic Info</section>;
    },
  };
});

// The page's other cards ask the server for what they show: not this suite's.
jest.mock("../../../UI/Utils/ProductFeedback", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Utils/ProductFeedback",
  ) as Record<string, unknown>;

  return {
    ...actual,
    useProductFeedbackSettings: () => {
      return null;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/UserProfile/SignInManagement",
  () => {
    return {
      useSignInManagement: () => {
        return null;
      },
      SsoManagedSignInNotice: (): React.ReactElement => {
        return <></>;
      },
    };
  },
);

const USER_ID: ObjectID = new ObjectID("10304000-0000-4000-8000-0000000000a1");

const PAGE_PROPS: PageComponentProps = {
  pageRoute: new Route("/dashboard/user-profile/overview"),
  currentProject: null,
  hasPaymentMethod: false,
};

// The page drawn in `language`, and what it hands its Basic Info card.
const drawPage: (language: string) => BasicInfoProps = (
  language: string,
): BasicInfoProps => {
  mockReaderLanguage = language;
  setDateDisplayLanguage(language);
  render(<UserProfileOverview {...PAGE_PROPS} />);

  expect(mockBasicInfo).not.toBeNull();

  return mockBasicInfo!;
};

const fieldNames: (props: BasicInfoProps) => Array<string> = (
  props: BasicInfoProps,
): Array<string> => {
  return props.formFields.map(
    (field: BasicInfoProps["formFields"][number]): string => {
      return Object.keys(field.field)[0] || "";
    },
  );
};

const timeFormatField: (
  props: BasicInfoProps,
) => BasicInfoProps["formFields"][number] = (
  props: BasicInfoProps,
): BasicInfoProps["formFields"][number] => {
  return props.formFields.find(
    (field: BasicInfoProps["formFields"][number]): boolean => {
      return Boolean(field.field["clockFormat"]);
    },
  )!;
};

// The card's line for the clock, drawn for `user`.
const drawCardLine: (props: BasicInfoProps, user: User) => HTMLElement = (
  props: BasicInfoProps,
  user: User,
): HTMLElement => {
  const line: BasicInfoProps["modelDetailProps"]["fields"][number] =
    props.modelDetailProps.fields.find(
      (
        field: BasicInfoProps["modelDetailProps"]["fields"][number],
      ): boolean => {
        return Boolean(field.field["clockFormat"]);
      },
    )!;

  render(<div data-testid="clock-line">{line.getElement!(user)}</div>);

  return screen.getByTestId("clock-line");
};

const userWith: (clock: string | null) => User = (
  clock: string | null,
): User => {
  const user: User = new User();
  user.id = USER_ID;
  user.clockFormat = clock as string;

  return user;
};

beforeEach(() => {
  mockBasicInfo = null;
  window.localStorage.clear();
  jest.spyOn(UserUtil, "getUserId").mockReturnValue(USER_ID);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  OneUptimeDate.setUserClock(null);
  setDateDisplayLanguage(null);
  forgetRememberedDateTexts();
  mockReaderLanguage = "en";
});

describe("the Basic Info card's Time Format, in English", () => {
  test("sits right after the time zone and before the language", () => {
    const props: BasicInfoProps = drawPage("en");

    expect(fieldNames(props)).toEqual([
      "email",
      "name",
      "companyPhoneNumber",
      "timezone",
      "clockFormat",
      "language",
    ]);
    expect(props.cardProps.description).toBe(
      "Your name and email as your team sees them, and the time zone, time format and language OneUptime uses with you.",
    );
  });

  test("offers both clocks, each with the time it writes, and Automatic as its empty value", () => {
    const field: BasicInfoProps["formFields"][number] = timeFormatField(
      drawPage("en"),
    );

    expect(field.title).toBe("Time Format");
    expect(field.fieldType).toBe(FormFieldSchemaType.Dropdown);
    expect(field.required).toBe(false);
    expect(field.placeholder).toBe("Automatic (from your browser)");
    expect(field.description).toBe(
      "The Dashboard and what OneUptime sends you use this format, on every browser. Automatic follows your browser, and is 12-hour in messages.",
    );
    expect(
      field.dropdownOptions!.map((option: DropdownOption) => {
        return [option.value, option.label, option.isUserContent];
      }),
    ).toEqual([
      ["12-hour", "12-hour (5:14 PM)", true],
      ["24-hour", "24-hour (17:14)", true],
    ]);
  });

  test("the card says Automatic quietly, or the clock chosen", () => {
    const props: BasicInfoProps = drawPage("en");

    const automatic: HTMLElement = drawCardLine(props, userWith(null));
    expect(automatic).toHaveTextContent("Automatic (from your browser)");
    expect(
      screen.getByTestId("user-profile-time-format-automatic"),
    ).toHaveClass("text-gray-500");
    cleanup();

    expect(
      drawCardLine(props, userWith(ClockFormat.TwentyFourHour)),
    ).toHaveTextContent("24-hour (17:14)");
    cleanup();

    expect(
      drawCardLine(props, userWith(ClockFormat.TwelveHour)),
    ).toHaveTextContent("12-hour (5:14 PM)");
  });

  test("saved, every time is on the clock chosen at once; cleared, on the browser's", () => {
    const props: BasicInfoProps = drawPage("en");

    props.onSaveSuccess(userWith(ClockFormat.TwentyFourHour));

    expect(OneUptimeDate.getUserClock()).toBe(ClockFormat.TwentyFourHour);
    expect(window.localStorage.getItem("user_clock")).toBe("24-hour");
    expect(
      OneUptimeDate.getTimeStringInTimezone(new Date("2026-01-01T17:14:00Z"), {
        timezone: "UTC",
      }),
    ).toBe("17:14");

    props.onSaveSuccess(userWith(null));

    expect(OneUptimeDate.getUserClock()).toBeNull();
    expect(window.localStorage.getItem("user_clock")).toBeNull();
  });
});

describe("the Basic Info card's Time Format, in German", () => {
  test("names each clock in German, with its time as German writes it", () => {
    const field: BasicInfoProps["formFields"][number] = timeFormatField(
      drawPage("de"),
    );
    const german: Record<string, string> = readDashboardLocale("de");

    expect(german[field.title]).toBe("Zeitformat");
    expect(german[field.placeholder!]).toBe("Automatisch (aus Ihrem Browser)");
    expect(german[field.description!]).toContain("12-Stunden-Format");
    expect(
      field.dropdownOptions!.map((option: DropdownOption) => {
        return option.label;
      }),
    ).toEqual(["12 Stunden (5:14 PM)", "24 Stunden (17:14)"]);
  });

  test("the card says Automatic, or the clock chosen, in German", () => {
    const props: BasicInfoProps = drawPage("de");

    expect(drawCardLine(props, userWith(null))).toHaveTextContent(
      "Automatisch (aus Ihrem Browser)",
    );
    cleanup();

    expect(
      drawCardLine(props, userWith(ClockFormat.TwentyFourHour)),
    ).toHaveTextContent("24 Stunden (17:14)");
  });
});

describe("in every Dashboard language", () => {
  test.each<[string, string, string]>([
    ["ko", "12시간제 (오후 5:14)", "24시간제 (17:14)"],
    ["ja", "12 時間制（午後5:14）", "24 時間制（17:14）"],
    ["ar", "12 ساعة (5:14 م)", "24 ساعة (17:14)"],
    ["fa", "۱۲ ساعته (۵:۱۴ ب.ظ.)", "۲۴ ساعته (۱۷:۱۴)"],
    ["da", "12 timer (5.14 PM)", "24 timer (17.14)"],
  ])(
    "%s names its clocks %p and %p",
    (language: string, twelveHour: string, twentyFourHour: string) => {
      const field: BasicInfoProps["formFields"][number] = timeFormatField(
        drawPage(language),
      );

      expect(
        field.dropdownOptions!.map((option: DropdownOption) => {
          return option.label.replace(/\s/g, " ");
        }),
      ).toEqual([twelveHour, twentyFourHour]);
    },
  );
});
