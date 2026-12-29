import { describe, expect, test } from "@jest/globals";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import {
  DashboardValueMapping,
  DashboardValueMappingMatch,
  DashboardValueMappings,
} from "../../../Types/Dashboard/DashboardValueMapping";
import {
  DashboardImportItem,
  ImportItemStatus,
  ImportNote,
} from "../../../Types/ObservabilityImport/ObservabilityImport";
import {
  COLOR_PICKER_SWATCHES,
  ColorSwatchOption,
} from "../../../UI/Components/ColorPicker/ColorPalette";
import {
  findValueMapping,
  readValueMappings,
} from "../../../Utils/Dashboard/ValueMappings";
import { PANEL_VALUE_MAPPINGS } from "../../../Utils/ObservabilityImport/Grafana/GrafanaDashboard";
import { GRAFANA_COLORS_BY_NAME } from "../../../Utils/ObservabilityImport/Grafana/GrafanaValueMappings";
import {
  DASHBOARD_SOURCE_KINDS,
  readImportSource,
} from "../../../Utils/ObservabilityImport/ImportSource";
import { planDashboardImport } from "../../../Utils/ObservabilityImport/ObservabilityImport";

/*
 * Grafana's value mappings, kept by the Value widget a stat becomes (issue
 * #22006). They were dropped, with a note, while no OneUptime widget had any:
 * a stat that read UP or DOWN in Grafana read 1 or 0 here.
 *
 * The shapes are the ones each of Grafana's versions exports: `mappings` with
 * a type by name (8 and after), by number (7), and an old singlestat's
 * `valueMaps` and `rangeMaps`.
 */

const { Value, Range, NoData }: typeof DashboardValueMappingMatch =
  DashboardValueMappingMatch;

// One panel of a dashboard, imported.
function importPanel(panel: Record<string, unknown>): DashboardImportItem {
  return planDashboardImport(
    readImportSource({
      text: JSON.stringify({
        title: "Ports",
        schemaVersion: 39,
        panels: [
          {
            id: 1,
            title: "wan1",
            gridPos: { x: 0, y: 0, w: 6, h: 4 },
            datasource: { type: "prometheus", uid: "p" },
            targets: [{ refId: "A", expr: "ifOperStatus" }],
            ...panel,
          },
        ],
      }),
      accepts: DASHBOARD_SOURCE_KINDS,
    }),
  ).items[0]!;
}

function importStat(
  mappings: Array<unknown>,
  unit?: string | undefined,
): DashboardImportItem {
  return importPanel({
    type: "stat",
    fieldConfig: { defaults: { mappings, ...(unit ? { unit } : {}) } },
  });
}

function mappingsOf(
  item: DashboardImportItem,
): Array<DashboardValueMapping> | undefined {
  const args: { valueMappings?: DashboardValueMappings } = (
    item.component as DashboardBaseComponent
  ).arguments as {
    valueMappings?: DashboardValueMappings;
  };

  return args.valueMappings?.mappings;
}

function saysNotKept(item: DashboardImportItem): boolean {
  return item.notes.some((note: ImportNote): boolean => {
    return note.text === PANEL_VALUE_MAPPINGS;
  });
}

describe("a stat's value mappings", () => {
  const INTERFACE: Array<unknown> = [
    {
      type: "value",
      options: {
        // Written in the order of their numbers, listed in their own.
        "1": { text: "UP", color: "green", index: 1 },
        "2": { text: "DOWN", color: "semi-dark-red", index: 0 },
      },
    },
    {
      type: "range",
      options: { from: 3, to: 7, result: { text: "Other", color: "#C4162A" } },
    },
    {
      type: "special",
      options: { match: "null+nan", result: { text: "UNKNOWN" } },
    },
  ];

  test("are the widget's own: values, ranges and no value, in their order, and the panel is converted exactly", () => {
    const item: DashboardImportItem = importStat(INTERFACE);

    expect(item.component?.componentType).toBe(
      DashboardComponentType.DataSourceValue,
    );
    expect(mappingsOf(item)).toEqual([
      { match: Value, value: "2", text: "DOWN", color: "#ef4444" },
      { match: Value, value: "1", text: "UP", color: "#16a34a" },
      { match: Range, from: 3, to: 7, text: "Other", color: "#c4162a" },
      { match: NoData, text: "UNKNOWN" },
    ]);
    expect(saysNotKept(item)).toBe(false);
    expect(item.status).toBe(ImportItemStatus.Exact);
  });

  test("read by the widget, they say what Grafana said", () => {
    const stored: DashboardValueMappings | null = readValueMappings({
      mappings: mappingsOf(importStat(INTERFACE)),
    });

    for (const [value, words] of [
      [1, "UP"],
      [2, "DOWN"],
      [5, "Other"],
      [null, "UNKNOWN"],
      [8, undefined],
    ] as Array<[number | null, string | undefined]>) {
      expect(findValueMapping({ value, mappings: stored })?.text).toBe(words);
    }
  });

  test("of a fraction shown in percent are in percent, as the widget's number is", () => {
    expect(
      mappingsOf(
        importStat(
          [
            { type: "value", options: { "0.07": { text: "Seven" } } },
            {
              type: "range",
              options: { from: 0.8, to: 1, result: { text: "Full" } },
            },
          ],
          "percentunit",
        ),
      ),
    ).toEqual([
      { match: Value, value: "7", text: "Seven" },
      { match: Range, from: 80, to: 100, text: "Full" },
    ]);
  });

  test("a range open at one end stays open, and one that only colors keeps the number", () => {
    expect(
      mappingsOf(
        importStat([
          {
            type: "range",
            options: { from: 95, to: null, result: { color: "red" } },
          },
        ]),
      ),
    ).toEqual([{ match: Range, from: 95, color: "#ef4444" }]);
  });

  test("the N/A every panel starts with is not taken for someone's words", () => {
    const item: DashboardImportItem = importStat([
      { type: "special", options: { match: "null", result: { text: "N/A" } } },
    ]);

    expect(mappingsOf(item)).toBeUndefined();
    expect(saysNotKept(item)).toBe(false);
  });

  test("of words, true and false are left out: a panel's number is never one", () => {
    const item: DashboardImportItem = importStat([
      { type: "value", options: { up: { text: "Up" }, "1": { text: "On" } } },
      { type: "special", options: { match: "true", result: { text: "Yes" } } },
    ]);

    expect(mappingsOf(item)).toEqual([
      { match: Value, value: "1", text: "On" },
    ]);
    expect(saysNotKept(item)).toBe(false);
  });

  test("with one by a regular expression are not kept in part: the note says so", () => {
    const item: DashboardImportItem = importStat([
      {
        type: "regex",
        options: { pattern: "^1", result: { text: "Starts with 1" } },
      },
      ...INTERFACE,
    ]);

    expect(mappingsOf(item)).toBeUndefined();
    expect(saysNotKept(item)).toBe(true);
    expect(item.status).toBe(ImportItemStatus.Approximate);
  });

  test("written by hand, or damaged, break nothing", () => {
    const item: DashboardImportItem = importStat([
      { type: "value" },
      { type: "value", options: { "1": "UP", "2": null } },
      { type: "range", options: { result: { text: "Of nothing" } } },
      { type: "range", options: { from: 9, to: 3, result: { text: "Back" } } },
      { type: "value", options: { "3": { text: "x", color: "text" } } },
    ]);

    expect(mappingsOf(item)).toEqual([
      { match: Range, from: 3, to: 9, text: "Back" },
      { match: Value, value: "3", text: "x" },
    ]);
  });

  test("that are no mappings at all are not kept, and said", () => {
    const item: DashboardImportItem = importStat([null, 7, "UP"]);

    expect(mappingsOf(item)).toBeUndefined();
    expect(saysNotKept(item)).toBe(true);
  });
});

describe("the mappings of older versions", () => {
  test("Grafana 7's, typed by number", () => {
    expect(
      mappingsOf(
        importStat([
          { id: 1, op: "=", type: 1, value: "1", text: "UP" },
          { id: 2, op: "=", type: 2, from: "2", to: "7", text: "DOWN" },
          { id: 3, op: "=", type: 1, value: "null", text: "No reading" },
          { id: 4, op: "=", type: 1, value: "null", text: "N/A" },
        ]),
      ),
    ).toEqual([
      { match: Value, value: "1", text: "UP" },
      { match: Range, from: 2, to: 7, text: "DOWN" },
      { match: NoData, text: "No reading" },
    ]);
  });

  const SINGLESTAT: Record<string, unknown> = {
    type: "singlestat",
    format: "none",
    valueMaps: [
      { op: "=", value: "null", text: "N/A" },
      { op: "=", value: "1", text: "UP" },
    ],
    rangeMaps: [
      { from: "null", to: "null", text: "N/A" },
      { from: "0", to: "50", text: "Low" },
    ],
  };

  test("a singlestat's: its values, or its ranges, whichever it is set to use", () => {
    expect(mappingsOf(importPanel({ ...SINGLESTAT, mappingType: 1 }))).toEqual([
      { match: Value, value: "1", text: "UP" },
    ]);
    expect(mappingsOf(importPanel({ ...SINGLESTAT, mappingType: 2 }))).toEqual([
      { match: Range, from: 0, to: 50, text: "Low" },
    ]);
  });

  test("a singlestat drawn as a gauge has no place for them, and says so", () => {
    const item: DashboardImportItem = importPanel({
      ...SINGLESTAT,
      mappingType: 1,
      gauge: { show: true, minValue: 0, maxValue: 100 },
    });

    expect(item.component?.componentType).toBe(
      DashboardComponentType.DataSourceGauge,
    );
    expect(mappingsOf(item)).toBeUndefined();
    expect(saysNotKept(item)).toBe(true);
  });
});

test.each(["gauge", "timeseries", "table"])(
  "a %s panel still says that its value mappings are not kept",
  (type: string) => {
    const item: DashboardImportItem = importPanel({
      type,
      fieldConfig: {
        defaults: {
          mappings: [{ type: "value", options: { "1": { text: "UP" } } }],
        },
      },
    });

    expect(mappingsOf(item)).toBeUndefined();
    expect(saysNotKept(item)).toBe(true);
  },
);

test("a color's name is the color OneUptime's color field offers under it", () => {
  const offered: Map<string, string> = new Map(
    COLOR_PICKER_SWATCHES.map((swatch: ColorSwatchOption): [string, string] => {
      return [swatch.name.toLowerCase(), swatch.hex];
    }),
  );

  for (const [name, hex] of Object.entries(GRAFANA_COLORS_BY_NAME)) {
    // It offers no yellow: Orange stands next to it, and would be both.
    expect([name, offered.get(name) ?? "none"]).toEqual([
      name,
      name === "yellow" ? "none" : hex,
    ]);
  }
});
