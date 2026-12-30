import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import i18next from "i18next";
import * as React from "react";
import { initReactI18next } from "react-i18next";
import {
  ImportNoteList,
  getImportNoteText,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ObservabilityImport/ImportParts";
import {
  AlertImportPlan,
  DashboardImportPlan,
  ImportNote,
} from "../../../Types/ObservabilityImport/ObservabilityImport";
import { WINDOW_NEAREST } from "../../../Utils/ObservabilityImport/AlertImportCommon";
import {
  DASHBOARD_TIME_RANGE_NEAREST,
  PANEL_PIE_FROM_CHART,
} from "../../../Utils/ObservabilityImport/Grafana/GrafanaDashboard";
import {
  ALERT_SOURCE_KINDS,
  DASHBOARD_SOURCE_KINDS,
  readImportSource,
} from "../../../Utils/ObservabilityImport/ImportSource";
import {
  planAlertImport,
  planDashboardImport,
} from "../../../Utils/ObservabilityImport/ObservabilityImport";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  readDashboardLocale,
  readDashboardLocaleAsDrawn,
} from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { readFixture } from "../../Utils/ObservabilityImport/ImportFixtures";

/*
 * WHAT AN IMPORT SAYS OF EACH PANEL AND RULE, IN THE READER'S LANGUAGE
 * (#22195).
 *
 * The notes after a Grafana or Datadog import were English in every language
 * but two, and in those the note named what OneUptime chose in English all
 * the same: "OneUptime ouvre sur Past 1 Day". A note now carries what was
 * chosen, and the page names it: a window as a length of time, a range and a
 * chart as their own pickers do.
 *
 * The notes are the converters' own, of the fixtures the import is tested
 * against.
 */

const dashboard: DashboardImportPlan = planDashboardImport(
  readImportSource({
    text: readFixture("grafana-mixed-loki-prometheus.json"),
    accepts: DASHBOARD_SOURCE_KINDS,
  }),
);

const alerts: AlertImportPlan = planAlertImport(
  readImportSource({
    text: readFixture("prometheus-rules.yaml"),
    accepts: ALERT_SOURCE_KINDS,
  }),
);

const EVERY_NOTE: ReadonlyArray<ImportNote> = [
  ...dashboard.notes,
  ...dashboard.items.flatMap((item: { notes: Array<ImportNote> }) => {
    return item.notes;
  }),
  ...dashboard.variables.flatMap((item: { notes: Array<ImportNote> }) => {
    return item.notes;
  }),
  ...alerts.items.flatMap((item: { notes: Array<ImportNote> }) => {
    return item.notes;
  }),
];

function noteSaying(text: string): ImportNote {
  const note: ImportNote | undefined = EVERY_NOTE.find(
    (candidate: ImportNote): boolean => {
      return candidate.text === text;
    },
  );

  if (!note) {
    throw new Error(`no note says ${text}`);
  }

  return note;
}

// The language's text with its placeholders filled in, as the file words it.
function filledIn(
  language: string,
  text: string,
  values: Record<string, string>,
): string {
  return Object.entries(values).reduce(
    (filled: string, [name, value]: [string, string]): string => {
      return filled.replace(`{{${name}}}`, value);
    },
    readDashboardLocaleAsDrawn(language)[text] || "",
  );
}

function said(language: string, note: ImportNote): string {
  return withoutIsolateMarks(
    getImportNoteText(note, dashboardTranslator(language)),
  );
}

describe("a note about what OneUptime chose", () => {
  test("names the window, the range and the chart in English for an English reader", () => {
    expect(said("en", noteSaying(WINDOW_NEAREST))).toBe(
      "It waits 3m before it fires; OneUptime waits 5\u00a0minutes, the nearest window it has.",
    );
    expect(said("en", noteSaying(DASHBOARD_TIME_RANGE_NEAREST))).toBe(
      "Grafana opens on now-6h to now; OneUptime opens on Past 1 Day, the nearest range it has.",
    );
    expect(said("en", noteSaying(PANEL_PIE_FROM_CHART))).toBe(
      "Grafana's piechart panel is drawn as OneUptime's Pie Chart.",
    );
  });

  test("names them in German for a German reader", () => {
    expect(said("de", noteSaying(WINDOW_NEAREST))).toBe(
      "Die Regel wartet 3m, bevor sie auslöst; OneUptime wartet 5\u00a0Minuten, das nächstgelegene Zeitfenster, das es hat.",
    );
    expect(said("de", noteSaying(DASHBOARD_TIME_RANGE_NEAREST))).toBe(
      "Grafana öffnet das Dashboard mit now-6h bis now; OneUptime öffnet es mit „Letzter Tag“, dem nächstgelegenen Zeitbereich, den es hat.",
    );
    expect(said("de", noteSaying(PANEL_PIE_FROM_CHART))).toBe(
      "Das Grafana-Panel vom Typ piechart wird in OneUptime als „Kreisdiagramm“ gezeichnet.",
    );
  });

  test.each([...DASHBOARD_LANGUAGES])(
    "%s names the range and the chart as their pickers do",
    (language: string) => {
      const words: Record<string, string> =
        readDashboardLocaleAsDrawn(language);

      expect(said(language, noteSaying(DASHBOARD_TIME_RANGE_NEAREST))).toBe(
        filledIn(language, DASHBOARD_TIME_RANGE_NEAREST, {
          from: "now-6h",
          to: "now",
          range: words["Past 1 Day"]!,
        }),
      );
      expect(said(language, noteSaying(PANEL_PIE_FROM_CHART))).toBe(
        filledIn(language, PANEL_PIE_FROM_CHART, {
          type: "piechart",
          chart: words["Pie Chart"]!,
        }),
      );
    },
  );

  test.each([...DASHBOARD_LANGUAGES])(
    "%s gives the window a length of time of its own, never the English option",
    (language: string) => {
      const text: string = said(language, noteSaying(WINDOW_NEAREST));

      expect(text).not.toMatch(/Past|Minutes|\{\{/);
      // Five, in the language's own digits.
      expect(text).toMatch(/[5۵٥]/);
    },
  );
});

describe("the notes on the page", () => {
  beforeAll(async () => {
    await i18next.use(initReactI18next).init({
      lng: "de",
      fallbackLng: "en",
      keySeparator: false,
      nsSeparator: false,
      interpolation: { escapeValue: false },
      resources: {
        en: { translation: readDashboardLocale("en") },
        de: { translation: readDashboardLocaleAsDrawn("de") },
      },
    });
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("a German reader is told in German which chart and which range it became", async () => {
    await act(async () => {
      render(
        <ImportNoteList
          notes={[
            noteSaying(PANEL_PIE_FROM_CHART),
            noteSaying(DASHBOARD_TIME_RANGE_NEAREST),
          ]}
        />,
      );
    });

    const list: string = withoutIsolateMarks(
      screen.getByTestId("import-notes").textContent || "",
    );

    expect(list).toContain("als „Kreisdiagramm“ gezeichnet");
    expect(list).toContain("öffnet es mit „Letzter Tag“");
    expect(list).not.toMatch(/Pie Chart|Past 1 Day/);
  });
});
