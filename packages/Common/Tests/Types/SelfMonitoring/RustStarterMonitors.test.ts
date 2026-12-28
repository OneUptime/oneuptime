import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  AlertImportItem,
  ImportedAlertRule,
} from "../../../Types/ObservabilityImport/ObservabilityImport";
import {
  getSelfMonitoringAlertRulesDocument,
  SELF_MONITORING_ALERT_RULES,
  SelfMonitoringAlertRule,
} from "../../../Types/SelfMonitoring/SelfMonitoringAlertRules";
import {
  AlertImportAction,
  buildImportedMonitorSteps,
  getImportedMonitorType,
} from "../../../Utils/ObservabilityImport/AlertImportMonitorBuilder";
import { convertPrometheusRules } from "../../../Utils/ObservabilityImport/Prometheus/PrometheusRules";

/*
 * Monitor This OneUptime makes a monitor of each alert to start from, as
 * Monitors > Import makes one of a Prometheus rule. The Rust server cannot
 * run that conversion: it holds a copy of what it writes, and this keeps the
 * copy the same. UPDATE_RUST_STARTER_MONITORS=1 npx jest RustStarterMonitors
 * writes it.
 */

const RUST_MONITORS_FILE: string = path.resolve(
  __dirname,
  "../../../../../rust/crates/ou-admin/src/admin_self_monitoring/starter_monitors.json",
);

const ID: RegExp =
  /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g;

// What stands in the copy where a monitor names something of its project.
const OF_THE_PROJECT: Array<string> = [
  "{{operational status}}",
  "{{degraded status}}",
  "{{offline status}}",
  "{{critical severity}}",
  "{{warning severity}}",
];

const idOf: (mark: string) => string = (mark: string): string => {
  const place: number = OF_THE_PROJECT.indexOf(mark) + 1;
  return `00000000-0000-4000-8000-${String(place).padStart(12, "0")}`;
};

const objectIdOf: (mark: string) => ObjectID = (mark: string): ObjectID => {
  return new ObjectID(idOf(mark));
};

/*
 * A monitor as it is stored, with {{id 1}}, {{id 2}} and so on where it has
 * made ids of its own: new ones each time.
 */
const storedMonitor: (item: AlertImportItem) => JSONObject = (
  item: AlertImportItem,
): JSONObject => {
  const rule: ImportedAlertRule = item.rule as ImportedAlertRule;
  const ids: Array<string> = [];

  const monitor: JSONObject = {
    name: item.name,
    description: rule.monitorDescription || "",
    monitorType: getImportedMonitorType(rule),
    monitorSteps: buildImportedMonitorSteps({
      rule,
      monitorName: item.name,
      seeds: {
        operationalStatusId: objectIdOf("{{operational status}}"),
        degradedStatusId: objectIdOf("{{degraded status}}"),
        offlineStatusId: objectIdOf("{{offline status}}"),
        rankedIncidentSeverityIds: [],
        rankedAlertSeverityIds: [
          objectIdOf("{{critical severity}}"),
          objectIdOf("{{warning severity}}"),
        ],
      },
      action: AlertImportAction.Alert,
    }).toJSON(),
  };

  return JSON.parse(
    JSON.stringify(monitor).replace(ID, (id: string): string => {
      const mark: string | undefined = OF_THE_PROJECT.find(
        (candidate: string): boolean => {
          return idOf(candidate) === id;
        },
      );

      if (mark) {
        return mark;
      }

      if (!ids.includes(id)) {
        ids.push(id);
      }

      return `{{id ${ids.indexOf(id) + 1}}}`;
    }),
  ) as JSONObject;
};

const expectedMonitors: () => JSONArray = (): JSONArray => {
  return convertPrometheusRules([
    getSelfMonitoringAlertRulesDocument(),
  ]).items.map(storedMonitor);
};

describe("the Rust server's copy of the monitors to start from", () => {
  test("rust/crates/ou-admin/src/admin_self_monitoring/starter_monitors.json is what the import makes of the rules", () => {
    const expected: string = `${JSON.stringify(expectedMonitors(), null, 2)}\n`;

    if (process.env["UPDATE_RUST_STARTER_MONITORS"] === "1") {
      fs.writeFileSync(RUST_MONITORS_FILE, expected);
    }

    const actual: string = fs.existsSync(RUST_MONITORS_FILE)
      ? fs.readFileSync(RUST_MONITORS_FILE, "utf8")
      : "";

    // Written again with UPDATE_RUST_STARTER_MONITORS=1 npx jest RustStarterMonitors.
    expect(actual).toBe(expected);
  });

  test("it has a monitor of every rule", () => {
    expect(
      expectedMonitors().map((monitor: unknown): unknown => {
        return (monitor as JSONObject)["name"];
      }),
    ).toEqual(
      SELF_MONITORING_ALERT_RULES.map(
        (rule: SelfMonitoringAlertRule): string => {
          return rule.alert;
        },
      ),
    );
  });
});
