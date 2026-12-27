import { describe, expect, test } from "@jest/globals";
import Hostname from "../../../Types/API/Hostname";
import { JSONObject } from "../../../Types/JSON";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import Port from "../../../Types/Port";
import { getMonitorStepSchema } from "../../../Utils/Schema/MonitorSchemas";

/*
 * Whether a Port monitor is up only once the directory behind its port has
 * answered (OneUptime issue #14359): kept with the step, and off for every
 * step that says nothing of it, as each did before there was such an option.
 */

function directoryStep(requireLdapAnswer?: boolean): MonitorStep {
  const step: MonitorStep = MonitorStep.getDefaultMonitorStep({
    monitorName: "Directory",
    monitorType: MonitorType.Port,
    onlineMonitorStatusId: new ObjectID("100000000000000000000021"),
    offlineMonitorStatusId: new ObjectID("100000000000000000000022"),
    defaultIncidentSeverityId: new ObjectID("100000000000000000000023"),
    defaultAlertSeverityId: new ObjectID("100000000000000000000024"),
  })
    .setMonitorDestination(new Hostname("dc01.corp.example.com"))
    .setPort(new Port(389));

  return requireLdapAnswer === undefined
    ? step
    : step.setRequireLdapAnswer(requireLdapAnswer);
}

// The step as it is sent and saved.
function saved(step: MonitorStep): JSONObject {
  return JSON.parse(JSON.stringify(step.toJSON())) as JSONObject;
}

describe("a step that requires an LDAP answer", () => {
  test("a new step of any type requires none", () => {
    expect(new MonitorStep().data!.requireLdapAnswer).toBeUndefined();

    for (const monitorType of Object.values(MonitorType)) {
      const step: MonitorStep = MonitorStep.getDefaultMonitorStep({
        monitorName: "Directory",
        monitorType,
        onlineMonitorStatusId: new ObjectID("100000000000000000000021"),
        offlineMonitorStatusId: new ObjectID("100000000000000000000022"),
        defaultIncidentSeverityId: new ObjectID("100000000000000000000023"),
        defaultAlertSeverityId: new ObjectID("100000000000000000000024"),
      });

      expect([monitorType, step.data!.requireLdapAnswer]).toEqual([
        monitorType,
        undefined,
      ]);
    }
  });

  test.each([true, false])(
    "%s is saved, read and copied as such",
    (on: boolean) => {
      const json: JSONObject = saved(directoryStep(on));

      expect((json["value"] as JSONObject)["requireLdapAnswer"]).toBe(on);
      expect(MonitorStep.fromJSON(json).data!.requireLdapAnswer).toBe(on);
      expect(MonitorStep.clone(directoryStep(on)).data!.requireLdapAnswer).toBe(
        on,
      );
      expect(getMonitorStepSchema().safeParse(json).success).toBe(true);
    },
  );

  test("a step that says nothing of it is saved without a word of it", () => {
    const json: JSONObject = saved(directoryStep());

    expect(json["value"]).not.toHaveProperty("requireLdapAnswer");
    expect(MonitorStep.fromJSON(json).data!.requireLdapAnswer).toBeUndefined();
    expect(getMonitorStepSchema().safeParse(json).success).toBe(true);

    // A null, as an API caller clears it, is no answer required either.
    (json["value"] as JSONObject)["requireLdapAnswer"] = null;
    expect(MonitorStep.fromJSON(json).data!.requireLdapAnswer).toBeUndefined();
  });

  test.each(["true", 1, {}, []])(
    "the schema takes no %j for it",
    (value: unknown) => {
      const json: JSONObject = saved(directoryStep());
      (json["value"] as JSONObject)["requireLdapAnswer"] = value as never;

      expect(getMonitorStepSchema().safeParse(json).success).toBe(false);
    },
  );

  test("it needs nothing else: no sign-in, no other field", () => {
    expect(
      MonitorStep.getValidationError(directoryStep(true), MonitorType.Port),
    ).toBeNull();
    // And what a Port monitor needs, it needs with it as well.
    expect(
      MonitorStep.getValidationError(
        directoryStep(true).setPort(undefined),
        MonitorType.Port,
      ),
    ).toBe("Port is required");
  });
});
