import { describe, expect, test } from "@jest/globals";
import { FilterType } from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import {
  StorageArrayAlertTemplate,
  getAllStorageArrayAlertTemplates,
} from "../../../Types/Monitor/StorageArrayAlertTemplates";
import ObjectID from "../../../Types/ObjectID";
import { HPE_WSAPI_LATENCY_WARNING_USEC } from "../../../Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiAlertTemplates";
import HpeWsapiPlatform from "../../../Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiPlatform";
import { HPE_WSAPI_METRICS } from "../../../Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiSeries";
import StorageSystem from "../../../Types/StorageArray/StorageSystem";

/*
 * The HPE 3PAR / Primera / Alletra 9000 alert templates (#11842), as the
 * monitors they build: every threshold, 10% hysteresis recovery, exact-zero
 * recovery for failed capacity, and state-in-label absent recovery.
 */

interface BuiltCriteria {
  fireType: FilterType;
  fireValue: number;
  recoverType: FilterType;
  recoverValue: number;
}

function built(template: StorageArrayAlertTemplate): BuiltCriteria {
  const step: MonitorStep = template.getMonitorStep({
    arrayIdentifier: "alletra-prod-01",
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
    monitorName: "HPE Alletra",
  });
  const instances: Array<MonitorCriteriaInstance> =
    step.data!.monitorCriteria.data!.monitorCriteriaInstanceArray;
  return {
    fireType: instances[0]!.data!.filters[0]!.filterType as FilterType,
    fireValue: Number(instances[0]!.data!.filters[0]!.value),
    recoverType: instances[1]!.data!.filters[0]!.filterType as FilterType,
    recoverValue: Number(instances[1]!.data!.filters[0]!.value),
  };
}

const TEMPLATES: Array<StorageArrayAlertTemplate> =
  getAllStorageArrayAlertTemplates().filter(
    (template: StorageArrayAlertTemplate): boolean => {
      return template.storageSystems.includes(StorageSystem.Hpe3par);
    },
  );

function template(id: string): StorageArrayAlertTemplate {
  const found: StorageArrayAlertTemplate | undefined = TEMPLATES.find(
    (entry: StorageArrayAlertTemplate): boolean => {
      return entry.id === id;
    },
  );
  expect(found).toBeDefined();
  return found!;
}

describe("the HPE 3PAR / Primera / Alletra alert templates", () => {
  test("are the heartbeat and fourteen HPE WSAPI templates, each for hpe.3par alone", () => {
    expect(
      TEMPLATES.map((entry: StorageArrayAlertTemplate): string => {
        return entry.id;
      }).sort(),
    ).toEqual(
      [
        HpeWsapiPlatform.heartbeat.templateId,
        ...HpeWsapiPlatform.alertTemplates.map(
          (entry: { id: string }): string => {
            return entry.id;
          },
        ),
      ].sort(),
    );
    expect(TEMPLATES).toHaveLength(15);
    for (const entry of TEMPLATES) {
      expect(entry.storageSystems).toEqual([StorageSystem.Hpe3par]);
    }
  });

  test.each([
    ["hpewsapi-capacity-high", FilterType.GreaterThan, 80, 72],
    ["hpewsapi-capacity-critical", FilterType.GreaterThan, 90, 81],
    ["hpewsapi-cpg-capacity-high", FilterType.GreaterThan, 80, 72],
    [
      "hpewsapi-read-latency-high",
      FilterType.GreaterThan,
      HPE_WSAPI_LATENCY_WARNING_USEC,
      4500,
    ],
    [
      "hpewsapi-write-latency-high",
      FilterType.GreaterThan,
      HPE_WSAPI_LATENCY_WARNING_USEC,
      4500,
    ],
    ["hpewsapi-controller-cpu-high", FilterType.GreaterThan, 85, 76.5],
  ])(
    "%s fires past its threshold and recovers 10% back from it",
    (id: string, fireType: FilterType, fire: number, recover: number) => {
      expect(built(template(id))).toEqual({
        fireType: fireType,
        fireValue: fire,
        recoverType: FilterType.LessThanOrEqualTo,
        recoverValue: recover,
      });
    },
  );

  test("failed physical capacity fires above 0 bytes and recovers at 0 bytes", () => {
    expect(built(template("hpewsapi-failed-capacity"))).toEqual({
      fireType: FilterType.GreaterThan,
      fireValue: 0,
      recoverType: FilterType.LessThanOrEqualTo,
      recoverValue: 0,
    });
  });

  test("state-in-label series fire above 0 and recover once the series disappears", () => {
    for (const id of [
      "hpewsapi-critical-alerts",
      "hpewsapi-warning-alerts",
      "hpewsapi-node-offline",
      "hpewsapi-disk-unhealthy",
      "hpewsapi-port-offline",
      "hpewsapi-cpg-not-normal",
      "hpewsapi-rcg-not-healthy",
    ]) {
      expect({ id, criteria: built(template(id)) }).toEqual({
        id,
        criteria: {
          fireType: FilterType.GreaterThan,
          fireValue: 0,
          recoverType: FilterType.EqualTo,
          recoverValue: 0,
        },
      });
    }
  });

  test("each numeric template description states its exact recovery threshold", () => {
    for (const [id, phrase] of [
      ["hpewsapi-capacity-high", "recover at 72% or less"],
      ["hpewsapi-capacity-critical", "recover at 81% or less"],
      ["hpewsapi-cpg-capacity-high", "recover at 72% or less"],
      ["hpewsapi-read-latency-high", "recover at 4.5 ms or less"],
      ["hpewsapi-write-latency-high", "recover at 4.5 ms or less"],
      ["hpewsapi-controller-cpu-high", "recover at 76.5% or less"],
    ] as Array<[string, string]>) {
      expect(template(id).description).toContain(phrase);
    }
  });

  test("heartbeat watches hpewsapi_array_info and fires on no data", () => {
    const heartbeat: StorageArrayAlertTemplate = template(
      "hpewsapi-array-stopped-reporting",
    );
    const step: MonitorStep = heartbeat.getMonitorStep({
      arrayIdentifier: "alletra-prod-01",
      onlineMonitorStatusId: ObjectID.generate(),
      offlineMonitorStatusId: ObjectID.generate(),
      defaultIncidentSeverityId: ObjectID.generate(),
      defaultAlertSeverityId: ObjectID.generate(),
      monitorName: "HPE Alletra",
    });
    expect(
      step.data?.storageArrayMonitor?.metricViewConfig.queryConfigs[0]
        ?.metricQueryData.filterData.metricName,
    ).toBe(HPE_WSAPI_METRICS.arrayInfo);
    expect(built(heartbeat)).toEqual({
      fireType: FilterType.LessThan,
      fireValue: 0,
      recoverType: FilterType.GreaterThanOrEqualTo,
      recoverValue: 0,
    });
  });
});
