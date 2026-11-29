import MonitorRecommendationCatalog from "../../../../Types/Monitor/Recommendation/MonitorRecommendationCatalog";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationResourceType,
} from "../../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";
import MonitorRecommendationUtil from "../../../../Types/Monitor/Recommendation/MonitorRecommendationUtil";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../../Types/Monitor/MonitorSteps";
import {
  VMWARE_LEGACY_SWAP_QUERIES,
  VMwareLegacySwapQuery,
  getVMwareLegacySwapMatches,
} from "../../../../Types/Monitor/VMwareLegacySwapMonitors";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * A monitor made from VM Memory Swapping or Resource Pool Memory Swapped
 * before #11468 fires on any swapped memory. It is not changed behind its
 * owner's back: its page offers the update. Until then it is still the
 * template - VMware > Recommendations does not offer the template again as
 * if the vCenter had no swapping alert at all. A monitor someone set up on
 * its own, at another threshold, is not mistaken for it.
 */

const ARGS: MonitorRecommendationArgs = {
  resourceIdentifier: "vcsa-prod.acme.lan",
  onlineMonitorStatusId: new ObjectID("10000000-0000-4000-8000-000000000001"),
  offlineMonitorStatusId: new ObjectID("10000000-0000-4000-8000-000000000002"),
  defaultIncidentSeverityId: new ObjectID(
    "10000000-0000-4000-8000-000000000003",
  ),
  defaultAlertSeverityId: new ObjectID("10000000-0000-4000-8000-000000000004"),
  monitorName: "vcsa-prod",
};

const RECOMMENDATIONS: Array<MonitorRecommendation> =
  MonitorRecommendationCatalog.getRecommendations(
    MonitorRecommendationResourceType.VMware,
  );

function recommendation(templateId: string): MonitorRecommendation {
  const found: MonitorRecommendation | undefined = RECOMMENDATIONS.find(
    (each: MonitorRecommendation): boolean => {
      return each.templateId === templateId;
    },
  );
  expect(found).toBeDefined();
  return found!;
}

// The step a monitor made from the version before #11468 carries.
function legacyStep(templateId: string): MonitorStep {
  const steps: Array<MonitorStep> =
    recommendation(templateId).getEquivalentMonitorSteps!(ARGS);
  expect(steps).toHaveLength(1);
  return steps[0]!;
}

// A monitor's steps holding the one step.
function stepsOf(step: MonitorStep): MonitorSteps {
  const steps: MonitorSteps = new MonitorSteps();
  steps.data = {
    monitorStepsInstanceArray: [step],
    defaultMonitorStatusId: ARGS.onlineMonitorStatusId,
  };
  return steps;
}

function covered(existing: Array<MonitorStep>): Set<string> {
  return MonitorRecommendationUtil.getCoveredRecommendationIds({
    recommendations: RECOMMENDATIONS,
    existingMonitorSteps: existing,
    args: ARGS,
  });
}

function idOf(templateId: string): string {
  return recommendation(templateId).recommendationId;
}

describe("Recommendations count a monitor made before the swap-out rate as the template", () => {
  test.each(
    VMWARE_LEGACY_SWAP_QUERIES.map((query: VMwareLegacySwapQuery) => {
      return query.templateId;
    }),
  )("%s: its old step is the template's", (templateId: string) => {
    const old: MonitorStep = legacyStep(templateId);
    // It is the old version: it reads swapped memory, not the rate.
    expect(getVMwareLegacySwapMatches(stepsOf(old))).toHaveLength(1);

    const coveredIds: Set<string> = covered([old]);
    expect(coveredIds.has(idOf(templateId))).toBe(true);
  });

  test("the old VM step covers VM Memory Swapping alone - not VM Swapped Memory High, which warns at 1 GiB", () => {
    const coveredIds: Set<string> = covered([
      legacyStep("vmware-vm-memory-swapping"),
    ]);
    expect([...coveredIds]).toEqual([idOf("vmware-vm-memory-swapping")]);
  });

  test("the old pool step covers the pool's swapping template alone", () => {
    const coveredIds: Set<string> = covered([
      legacyStep("vmware-resource-pool-memory-swapped"),
    ]);
    expect([...coveredIds]).toEqual([
      idOf("vmware-resource-pool-memory-swapped"),
    ]);
  });

  test("a monitor made from today's version is the template too, and differs from the old one", () => {
    const today: MonitorStep = recommendation(
      "vmware-vm-memory-swapping",
    ).getMonitorStep(ARGS);
    expect(getVMwareLegacySwapMatches(stepsOf(today))).toEqual([]);
    expect(covered([today]).has(idOf("vmware-vm-memory-swapping"))).toBe(true);

    const fingerprints: Array<string> =
      MonitorRecommendationUtil.getSerializedFingerprintsForRecommendation({
        recommendation: recommendation("vmware-vm-memory-swapping"),
        args: ARGS,
      });
    // Today's first, then the old version's.
    expect(fingerprints).toHaveLength(2);
    expect(new Set(fingerprints).size).toBe(2);
  });

  test("a template with no older version has its own fingerprint only", () => {
    const swappedHigh: MonitorRecommendation = recommendation(
      "vmware-vm-swapped-memory-high",
    );
    expect(swappedHigh.getEquivalentMonitorSteps).toBeUndefined();
    expect(
      MonitorRecommendationUtil.getSerializedFingerprintsForRecommendation({
        recommendation: swappedHigh,
        args: ARGS,
      }),
    ).toHaveLength(1);
  });

  test("an old monitor of another vCenter covers nothing here", () => {
    const elsewhere: Array<MonitorStep> = recommendation(
      "vmware-vm-memory-swapping",
    ).getEquivalentMonitorSteps!({
      ...ARGS,
      resourceIdentifier: "vcsa-lab.acme.lan",
    });
    expect(covered(elsewhere).size).toBe(0);
  });
});
