import {
  HostAlertTemplate,
  HostAlertTemplateArgs,
  getAllHostAlertTemplates,
  getBareMetalHostAlertTemplates,
  getHostAlertTemplateById,
  getHostAlertTemplatesFor,
} from "../../../Types/Monitor/HostAlertTemplates";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import ObjectID from "../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

const SAMPLE_ARGS: HostAlertTemplateArgs = {
  hostIdentifier: "baremetal-db-01",
  onlineMonitorStatusId: ObjectID.generate(),
  offlineMonitorStatusId: ObjectID.generate(),
  defaultIncidentSeverityId: ObjectID.generate(),
  defaultAlertSeverityId: ObjectID.generate(),
  monitorName: "baremetal-db-01 BMC",
};

describe("Bare-Metal Redfish BMC Host Alert Templates (#13574)", () => {
  test("exports four distinct BMC hardware templates without altering server defaults", () => {
    const bmcTemplates: Array<HostAlertTemplate> =
      getBareMetalHostAlertTemplates();
    const ids: Array<string> = bmcTemplates.map((t: HostAlertTemplate) => {
      return t.id;
    });

    expect(ids).toEqual([
      "bmc-power-supply-failed",
      "bmc-drive-degraded",
      "bmc-thermal-critical",
      "bmc-server-powered-off",
    ]);

    const serverIds: Array<string> = getAllHostAlertTemplates().map(
      (t: HostAlertTemplate) => {
        return t.id;
      },
    );
    expect(serverIds).not.toContain("bmc-power-supply-failed");
  });

  test("getHostAlertTemplatesFor returns Stopped Reporting + all BMC hardware templates", () => {
    const forBmc: Array<HostAlertTemplate> = getHostAlertTemplatesFor({
      isBareMetalBmc: true,
    });
    const ids: Array<string> = forBmc.map((t: HostAlertTemplate) => {
      return t.id;
    });

    expect(ids).toEqual([
      "host-stopped-reporting",
      "bmc-power-supply-failed",
      "bmc-drive-degraded",
      "bmc-thermal-critical",
      "bmc-server-powered-off",
    ]);
  });

  test("each BMC template builds a valid MonitorStep and is retrievable by id", () => {
    for (const template of getBareMetalHostAlertTemplates()) {
      expect(getHostAlertTemplateById(template.id)?.id).toBe(template.id);
      const step: MonitorStep = template.getMonitorStep(SAMPLE_ARGS);
      expect(step.data?.hostMonitor?.hostIdentifier).toBe("baremetal-db-01");
      expect(
        step.data?.hostMonitor?.metricViewConfig?.queryConfigs?.length,
      ).toBe(1);
    }
  });
});
