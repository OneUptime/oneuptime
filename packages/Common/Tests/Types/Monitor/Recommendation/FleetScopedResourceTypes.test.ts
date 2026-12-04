import FleetAlertPolicyBuilder from "../../../../Types/Monitor/Recommendation/FleetAlertPolicyBuilder";
import {
  FLEET_SCOPED_RESOURCE_TYPES,
  isFleetScopedResourceType,
} from "../../../../Types/Monitor/Recommendation/FleetScopedResourceTypes";
import { MonitorRecommendationResourceType } from "../../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHICH RESOURCE TYPES OFFER FLEET-WIDE BASELINE ALERTS, ASKED WITHOUT THE
 * TEMPLATES (#12704).
 *
 * The dialog that adds a cluster, host or array asks whether its type has
 * fleet-wide baseline alerts to offer, and loads the panel that offers them
 * only for those types. It asks FleetScopedResourceTypes, so the page that
 * holds the dialog does not load FleetAlertPolicyBuilder, the catalog and
 * every monitor type's alert templates with it. The list must answer as the
 * builder does, for every resource type.
 */
const ALL_RESOURCE_TYPES: Array<MonitorRecommendationResourceType> =
  Object.values(MonitorRecommendationResourceType);

describe("FleetScopedResourceTypes", () => {
  test("names exactly the types the builder has a fleet scope for", () => {
    const builderTypes: Array<MonitorRecommendationResourceType> =
      ALL_RESOURCE_TYPES.filter(
        (resourceType: MonitorRecommendationResourceType): boolean => {
          return FleetAlertPolicyBuilder.supportsFleetScope(resourceType);
        },
      );

    expect([...FLEET_SCOPED_RESOURCE_TYPES].sort()).toEqual(
      [...builderTypes].sort(),
    );
    expect(new Set(FLEET_SCOPED_RESOURCE_TYPES).size).toBe(
      FLEET_SCOPED_RESOURCE_TYPES.length,
    );
  });

  test.each(
    ALL_RESOURCE_TYPES.map(
      (
        resourceType: MonitorRecommendationResourceType,
      ): [MonitorRecommendationResourceType] => {
        return [resourceType];
      },
    ),
  )(
    "answers for %s as the builder does",
    (resourceType: MonitorRecommendationResourceType) => {
      expect(isFleetScopedResourceType(resourceType)).toBe(
        FleetAlertPolicyBuilder.supportsFleetScope(resourceType),
      );
    },
  );

  test("a resource with no type is offered none", () => {
    expect(isFleetScopedResourceType(undefined)).toBe(false);
  });

  // What keeps it light: nothing but the resource types' enum.
  test("imports no template, the catalog or the builder", () => {
    const source: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../Types/Monitor/Recommendation/FleetScopedResourceTypes.ts",
      ),
      "utf8",
    );
    const imported: Array<string> = Array.from(
      source.matchAll(/from "([^"]+)"/g),
      (match: RegExpMatchArray): string => {
        return match[1]!;
      },
    );

    expect(imported).toEqual(["./MonitorRecommendationTypes"]);
  });
});
