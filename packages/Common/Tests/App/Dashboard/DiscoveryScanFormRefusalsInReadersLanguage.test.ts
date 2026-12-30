import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import NetworkDeviceDiscoveryScan from "../../../Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import FormValues from "../../../UI/Components/Forms/Types/FormValues";
import {
  isRightToLeftLanguage,
  RIGHT_TO_LEFT,
} from "../../../Types/ReadingDirection";
import { Translator } from "../../../Types/Translator";
import ScanNameUtil from "../../../Utils/NetworkDiscovery/ScanNameUtil";
import ScanTargetUtil from "../../../Utils/NetworkDiscovery/ScanTargetUtil";
import {
  validateRescanInterval,
  validateScanName,
  validateScanTarget,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/NetworkDevice/DiscoveryScanFormValidation";
import { drawLine, getDrawnText } from "../../Helpers/BidiLayout";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";

/*
 * WHY THE SCAN FORM REFUSES WHAT WAS TYPED, IN THE READER'S LANGUAGE (#22254).
 *
 * The form asks the check the server asks (ScanTargetUtil, ScanNameUtil),
 * which said its reasons in English only: a German reader typed "10.0.0.0/99"
 * and read "Prefix length "/99" in "10.0.0.0/99" is out of range."
 */

// One target for each reason, and what of it the refusal quotes.
const REFUSED: ReadonlyArray<{ target: string; quotes: Array<string> }> = [
  { target: "", quotes: [] },
  { target: "1".repeat(65), quotes: [] },
  { target: "printer", quotes: ["printer"] },
  { target: "10.0.0/24", quotes: ["10.0.0/24"] },
  { target: "10.0.300.0/24", quotes: ["300", "10.0.300.0/24"] },
  { target: "10.0.0.0/99", quotes: ["/99", "10.0.0.0/99"] },
  { target: "10.0.x.1", quotes: ["x", "10.0.x.1", "16-22"] },
  { target: "10.0.22-16.1", quotes: ["22-16", "10.0.22-16.1", "16-22"] },
  { target: "10.0.0.0/8", quotes: ["10.0.0.0/8"] },
];

const TOO_LONG_A_NAME: string = "a".repeat(101);

function values(
  typed: Record<string, unknown>,
): FormValues<NetworkDeviceDiscoveryScan> {
  return typed as FormValues<NetworkDeviceDiscoveryScan>;
}

// A sentence as a reader reads it: its no-break spaces are spaces.
function plain(text: string | null): string | null {
  return text && text.replace(/\s/g, " ");
}

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: Object.fromEntries(
      ["de", "fa"].map((language: string) => {
        return [language, { translation: readDashboardLocale(language) }];
      }),
    ),
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

afterEach(async () => {
  await i18next.changeLanguage("en");
});

describe("the scan form", () => {
  test("in German: a target, a name and an interval", async () => {
    await i18next.changeLanguage("de");

    expect(plain(validateScanTarget(values({ cidr: "10.0.0.0/99" })))).toBe(
      "Die Präfixlänge „/99“ in „10.0.0.0/99“ liegt außerhalb des gültigen Bereichs. Ein IPv4-Präfix muss zwischen /0 und /32 liegen.",
    );
    expect(plain(validateScanTarget(values({ cidr: "10.0.0.0/8" })))).toBe(
      "„10.0.0.0/8“ umfasst 16.777.214 Adressen und überschreitet damit das Scanlimit von 32.768 Adressen. Grenzen Sie das Ziel ein (ein kleineres Subnetz oder engere Oktettbereiche), oder teilen Sie es auf mehrere Scans auf.",
    );
    expect(plain(validateScanName(values({ name: TOO_LONG_A_NAME })))).toBe(
      "Ein Scanname darf höchstens 100 Zeichen lang sein. Dieser hat 101.",
    );
    expect(
      plain(
        validateRescanInterval(
          values({ isRecurring: true, rescanIntervalInMinutes: "1.5" }),
        ),
      ),
    ).toBe(
      "Das Intervall für erneuten Scan muss eine ganze Zahl von Minuten sein.",
    );
  });

  test("in Persian: counts in its digits, what was typed as it was typed", async () => {
    await i18next.changeLanguage("fa");

    const refusal: string =
      validateScanTarget(values({ cidr: "10.0.0.0/8" })) || "";

    expect(refusal).toContain("10.0.0.0/8");
    expect(refusal).toContain("۳۲٬۷۶۸");
    expect(
      validateRescanInterval(
        values({ isRecurring: true, rescanIntervalInMinutes: 1 }),
      ),
    ).toMatch(/[۰-۹]/);
  });

  test("in English: as the server says it", () => {
    for (const { target } of REFUSED) {
      if (target) {
        expect(validateScanTarget(values({ cidr: target }))).toBe(
          ScanTargetUtil.getValidationError(target),
        );
      }
    }
  });
});

/*
 * What was typed is drawn as it was typed: after an Arabic letter a browser
 * draws "22-16" as "16-22", unless it is set apart.
 */
describe.each(DASHBOARD_LANGUAGES.filter(isRightToLeftLanguage))(
  "%s, read from the right",
  (language: string) => {
    test.each(REFUSED)(
      "draws $target and the examples as they are written",
      ({ target, quotes }: { target: string; quotes: Array<string> }) => {
        const refusal: string =
          ScanTargetUtil.getValidationError(
            target,
            dashboardTranslator(language),
          ) || "";
        const drawn: string = getDrawnText(drawLine(refusal, RIGHT_TO_LEFT));
        const examples: Array<string> = [
          ScanTargetUtil.EXAMPLE_CIDR,
          ScanTargetUtil.EXAMPLE_OCTET_RANGE,
        ].filter((example: string) => {
          return refusal.includes(example);
        });

        for (const written of [...quotes, ...examples]) {
          expect(drawn).toContain(written);
        }
      },
    );
  },
);

describe.each(DASHBOARD_LANGUAGES)("%s", (language: string) => {
  const translator: Translator = dashboardTranslator(language);

  test.each(REFUSED)(
    "words why $target is refused, and quotes it",
    ({ target, quotes }: { target: string; quotes: Array<string> }) => {
      const english: string | null = ScanTargetUtil.getValidationError(target);
      const worded: string | null = ScanTargetUtil.getValidationError(
        target,
        translator,
      );

      expect(english).toBeTruthy();
      expect(worded).toBeTruthy();
      expect(worded).not.toBe(english);
      expect(worded).not.toMatch(/\{\{|\}\}/);

      for (const quote of quotes) {
        expect(worded).toContain(quote);
      }
    },
  );

  test("words why a name is refused", () => {
    for (const name of [42, TOO_LONG_A_NAME]) {
      const worded: string | null = ScanNameUtil.getValidationError(
        name,
        translator,
      );

      expect(worded).toBeTruthy();
      expect(worded).not.toBe(ScanNameUtil.getValidationError(name));
    }
  });
});
