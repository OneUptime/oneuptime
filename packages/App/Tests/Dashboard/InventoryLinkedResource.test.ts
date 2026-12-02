import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import EntityType from "Common/Types/Telemetry/EntityType";
import Includes from "Common/Types/BaseDatabase/Includes";
import ObjectID from "Common/Types/ObjectID";
import Alert from "Common/Models/DatabaseModels/Alert";
import Incident from "Common/Models/DatabaseModels/Incident";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  LinkedResource,
  LinkedResourceKind,
  buildLinkedResourceQuery,
  canHaveLinkedResource,
  describeMissingLink,
  getLinkedResourceKindForEntityType,
  getLinkedResourceQueryField,
} from "../../FeatureSet/Dashboard/src/Components/Inventory/LinkedResource";

const LINKED_RESOURCE_FILE: string = path.resolve(
  __dirname,
  "../../FeatureSet/Dashboard/src/Components/Inventory/LinkedResource.ts",
);

/*
 * An inventory item owns no incidents, alerts or maintenance windows. It
 * reaches them through the typed row it mirrors — a Service, Host or
 * KubernetesCluster — all three of which Incident, Alert and
 * ScheduledMaintenance already relate to.
 *
 * Two things can go quietly wrong with that:
 *
 *   - The relation name could drift. `services` / `hosts` /
 *     `kubernetesClusters` are strings here, and a wrong one produces a query
 *     the API accepts and that matches nothing, so the page renders an empty
 *     table that reads as "no incidents" rather than as a bug.
 *   - An entity type could be assumed to reach a typed row when it cannot. A
 *     pod has no Host row of its own; promising one sends people looking for
 *     a page that will never exist.
 *
 * The first is checked against the real model classes rather than against a
 * copy of the names.
 */

const ALL_KINDS: Array<LinkedResourceKind> = Object.values(LinkedResourceKind);

describe("the relation names exist on the models that carry them", () => {
  /*
   * Instantiating each model gives the property set the API will accept.
   * Checking against that, rather than against a literal, is what makes a
   * renamed relation fail here instead of silently matching nothing.
   */
  const MODELS: Array<{ label: string; instance: BaseModel }> = [
    { label: "Incident", instance: new Incident() },
    { label: "Alert", instance: new Alert() },
    { label: "ScheduledMaintenance", instance: new ScheduledMaintenance() },
  ];

  test("there are kinds to check", () => {
    expect(ALL_KINDS.length).toBeGreaterThan(0);
  });

  for (const model of MODELS) {
    for (const kind of ALL_KINDS) {
      test(`${model.label} has a "${getLinkedResourceQueryField(kind)}" relation`, () => {
        expect(
          Object.prototype.hasOwnProperty.call(
            model.instance,
            getLinkedResourceQueryField(kind),
          ),
        ).toBe(true);
      });
    }
  }
});

describe("query building", () => {
  const ID: ObjectID = new ObjectID("d4e5f6a7-b8c9-0123-def1-234567890123");

  test.each(ALL_KINDS)(
    "%s builds a single-relation query",
    (kind: LinkedResourceKind) => {
      const resource: LinkedResource = { kind, id: ID };
      const query: Record<string, Includes> =
        buildLinkedResourceQuery(resource);

      expect(Object.keys(query)).toEqual([getLinkedResourceQueryField(kind)]);
    },
  );

  test("the query selects by the resource id", () => {
    const query: Record<string, Includes> = buildLinkedResourceQuery({
      kind: LinkedResourceKind.Service,
      id: ID,
    });

    const includes: Includes = query["services"]!;

    expect(includes).toBeInstanceOf(Includes);
    expect(includes.values.map(String)).toEqual([ID.toString()]);
  });

  test("each kind maps to a distinct relation", () => {
    // Two kinds sharing a relation would silently query the wrong table.
    const fields: Array<string> = ALL_KINDS.map(
      (kind: LinkedResourceKind): string => {
        return getLinkedResourceQueryField(kind);
      },
    );

    expect(new Set(fields).size).toBe(fields.length);
  });
});

describe("which entity types can reach a typed row", () => {
  test.each([
    [EntityType.Service, LinkedResourceKind.Service],
    [EntityType.Host, LinkedResourceKind.Host],
    [EntityType.KubernetesCluster, LinkedResourceKind.KubernetesCluster],
    [EntityType.DockerHost, LinkedResourceKind.DockerHost],
    [EntityType.PodmanHost, LinkedResourceKind.PodmanHost],
    [EntityType.ProxmoxCluster, LinkedResourceKind.ProxmoxCluster],
    [EntityType.OpenStackCloud, LinkedResourceKind.OpenStackCloud],
    [EntityType.VMwareVCenter, LinkedResourceKind.VMwareVCenter],
    [EntityType.XcpNgPool, LinkedResourceKind.XcpNgPool],
    [EntityType.CephCluster, LinkedResourceKind.CephCluster],
    [EntityType.StorageArray, LinkedResourceKind.StorageArray],
    [EntityType.DockerSwarmCluster, LinkedResourceKind.DockerSwarmCluster],
    [EntityType.Database, LinkedResourceKind.DatabaseServer],
    [EntityType.DatabaseServer, LinkedResourceKind.DatabaseServer],
    [EntityType.CloudResource, LinkedResourceKind.CloudResource],
  ])("%s maps to %s", (entityType: EntityType, kind: LinkedResourceKind) => {
    expect(getLinkedResourceKindForEntityType(entityType)).toBe(kind);
    expect(canHaveLinkedResource(entityType)).toBe(true);
  });

  test.each([
    EntityType.KubernetesPod,
    EntityType.Container,
    EntityType.Process,
    EntityType.ExternalService,
    EntityType.Appliance,
    EntityType.NetworkDevice,
    EntityType.IoTDevice,
  ])("%s reaches nothing, and says so", (entityType: EntityType) => {
    /*
     * These are the types the empty state exists for. Claiming a link would
     * send someone hunting for a page that does not exist.
     */
    expect(getLinkedResourceKindForEntityType(entityType)).toBeNull();
    expect(canHaveLinkedResource(entityType)).toBe(false);
  });

  test("every entity type gets a definite answer", () => {
    for (const entityType of Object.values(EntityType)) {
      const kind: LinkedResourceKind | null =
        getLinkedResourceKindForEntityType(entityType);

      expect(kind === null || ALL_KINDS.includes(kind)).toBe(true);
    }
  });

  test("an unknown or missing type reaches nothing rather than guessing", () => {
    expect(getLinkedResourceKindForEntityType("future.thing")).toBeNull();
    expect(getLinkedResourceKindForEntityType(undefined)).toBeNull();
    expect(canHaveLinkedResource(undefined)).toBe(false);
  });
});

describe("the empty-state sentence", () => {
  test("names the kind of thing the reader is looking at", () => {
    expect(
      describeMissingLink(EntityType.KubernetesPod, "incidents"),
    ).toContain("This Kubernetes pod does not carry its own");
  });

  /*
   * The type is a noun in the middle of the sentence (#7862): "This
   * Kubernetes pod", never a label's "A Kubernetes Pod", and no article
   * that has to agree with it ("A ESXi Host", "A IoT Device", "A Appliance").
   * Names keep their capitals: Docker, OpenStack, ESXi, IoT, vCenter.
   */
  test.each([
    [EntityType.Container, "This container does not"],
    [EntityType.Process, "This process does not"],
    [EntityType.ServerlessFunction, "This serverless function does not"],
    [EntityType.VMwareHost, "This ESXi host does not"],
    [EntityType.IoTDevice, "This IoT device does not"],
    [EntityType.OpenStackInstance, "This OpenStack instance does not"],
    [EntityType.ExternalService, "This external service does not"],
    [EntityType.ExternalDatabase, "This external database does not"],
    [EntityType.Appliance, "This appliance does not"],
    [EntityType.DockerHost, "This Docker host does not"],
    [EntityType.VMwareVCenter, "This vCenter does not"],
  ])("names a %s mid-sentence: %s", (entityType: string, named: string) => {
    const sentence: string = describeMissingLink(entityType, "incidents");

    expect(sentence).toContain(named);
    expect(sentence).not.toMatch(/\. An? /);
  });

  /*
   * The signal takes its capital from the Translator alone (#7772): it is a
   * term at the start of a sentence. Nothing capitalises the sentence
   * afterwards (#7861), so a signal that stopped being a term - one put in
   * as it is written, "alerts" - would read "alerts are raised..." here.
   */
  test("starts with the signal, capitalised", () => {
    expect(
      describeMissingLink(EntityType.Container, "alerts").startsWith("Alerts"),
    ).toBe(true);
    expect(
      describeMissingLink(
        EntityType.Container,
        "maintenance windows",
      ).startsWith("Maintenance windows"),
    ).toBe(true);
  });

  test.each([
    ["incidents", "Incidents"],
    ["alerts", "Alerts"],
    ["maintenance windows", "Maintenance windows"],
  ])(
    "without a type, starts with the signal's capital too: %s",
    (signal: string, capitalised: string) => {
      expect(describeMissingLink(undefined, signal)).toBe(
        `${capitalised} are raised against services, hosts and Kubernetes clusters. This item does not carry its own — look at the service or host it belongs to, which you can find under Connections.`,
      );
    },
  );

  test.each([
    ["incidents", "Incidents"],
    ["alerts", "Alerts"],
    ["maintenance windows", "Maintenance windows"],
  ])(
    "with a type, starts with the signal's capital: %s",
    (signal: string, capitalised: string) => {
      expect(describeMissingLink(EntityType.KubernetesPod, signal)).toBe(
        `${capitalised} are raised against services, hosts and Kubernetes clusters. This Kubernetes pod does not carry its own — look at the service or host it belongs to, which you can find under Connections.`,
      );
    },
  );

  test("points somewhere the reader can actually go", () => {
    // A dead end is worse than an empty table.
    expect(
      describeMissingLink(EntityType.KubernetesPod, "incidents"),
    ).toContain("Connections");
  });

  test("degrades without an entity type: the item, not its type, carries none", () => {
    const sentence: string = describeMissingLink(undefined, "incidents");

    expect(sentence).toContain("This item does not carry its own");
    expect(sentence).toContain("Connections");
    expect(sentence).not.toContain("{{");
  });

  test("capitalises nothing itself: the capital is the Translator's", () => {
    const code: string = fs
      .readFileSync(LINKED_RESOURCE_FILE, "utf8")
      .replace(/\/\*[\s\S]*?\*\//g, " ")
      .replace(/\/\/.*$/gm, " ");

    // A module that read nothing would pass anything.
    expect(code).toContain("describeMissingLink");
    expect(code).not.toMatch(/capitalizeFirst|toLocaleUpperCase|toUpperCase/);
  });
});
