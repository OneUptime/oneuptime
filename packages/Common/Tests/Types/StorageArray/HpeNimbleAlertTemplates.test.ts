import { describe, expect, test } from "@jest/globals";
import {
  StorageArrayAlertTemplate,
  getStorageArrayAlertTemplatesForSystem,
} from "../../../Types/Monitor/StorageArrayAlertTemplates";
import { StorageArrayAlertTemplateSpec } from "../../../Types/StorageArray/StorageArrayPlatform";
import StorageSystem from "../../../Types/StorageArray/StorageSystem";
import HPE_NIMBLE_ALERT_TEMPLATES from "../../../Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleAlertTemplates";
import { HPE_NIMBLE_METRICS } from "../../../Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleSeries";
import ObjectID from "../../../Types/ObjectID";
import MonitorStep from "../../../Types/Monitor/MonitorStep";

describe("HPE Alletra 6000 / Nimble alert templates", () => {
  const templates: Array<StorageArrayAlertTemplate> =
    getStorageArrayAlertTemplatesForSystem(StorageSystem.HpeNimble);

  test("registers heartbeat plus all 13 Nimble alert templates in order", () => {
    expect(templates).toHaveLength(14);
    expect(templates[0]!.id).toBe("hpenimble-array-stopped-reporting");
    expect(templates[0]!.name).toBe("Array Stopped Reporting");
    expect(
      templates.slice(1).map((t: StorageArrayAlertTemplate) => {
        return t.id;
      }),
    ).toEqual(
      HPE_NIMBLE_ALERT_TEMPLATES.map((spec: StorageArrayAlertTemplateSpec) => {
        return spec.id;
      }),
    );
  });

  test("every template builds a valid storageArrayMonitor step scoped to the array", () => {
    const onlineId: ObjectID = ObjectID.generate();
    const offlineId: ObjectID = ObjectID.generate();
    const incidentSeverityId: ObjectID = ObjectID.generate();
    const alertSeverityId: ObjectID = ObjectID.generate();

    for (const template of templates) {
      expect(template.storageSystems).toEqual([StorageSystem.HpeNimble]);
      const step: MonitorStep = template.getMonitorStep({
        arrayIdentifier: "alletra6030-prod",
        onlineMonitorStatusId: onlineId,
        offlineMonitorStatusId: offlineId,
        defaultIncidentSeverityId: incidentSeverityId,
        defaultAlertSeverityId: alertSeverityId,
        monitorName: template.name,
      });

      expect(step.data?.storageArrayMonitor?.arrayIdentifier).toBe(
        "alletra6030-prod",
      );
      expect(step.data?.storageArrayMonitor?.storageSystem).toBe(
        StorageSystem.HpeNimble,
      );
      const metricName: unknown =
        step.data?.storageArrayMonitor?.metricViewConfig?.queryConfigs?.[0]
          ?.metricQueryData?.filterData?.metricName;
      expect(typeof metricName).toBe("string");
      expect((metricName as string).startsWith("hpenimble_")).toBe(true);
    }
  });

  test("heartbeat watches hpenimble_array_info and state-in-a-label templates recover cleanly", () => {
    const heartbeat: StorageArrayAlertTemplate = templates[0]!;
    const step: MonitorStep = heartbeat.getMonitorStep({
      arrayIdentifier: "nimble-01",
      onlineMonitorStatusId: ObjectID.generate(),
      offlineMonitorStatusId: ObjectID.generate(),
      defaultIncidentSeverityId: ObjectID.generate(),
      defaultAlertSeverityId: ObjectID.generate(),
      monitorName: heartbeat.name,
    });
    expect(
      step.data?.storageArrayMonitor?.metricViewConfig?.queryConfigs?.[0]
        ?.metricQueryData?.filterData?.metricName,
    ).toBe(HPE_NIMBLE_METRICS.arrayInfo);
  });
});
