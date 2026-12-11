import { describe, expect, test } from "@jest/globals";
import {
  DOCKER_SWARM_CLUSTER_NAME_ATTRIBUTE,
  DOCKER_SWARM_TASK_LABEL_ATTRIBUTE_NAMES,
  fileDockerSwarmTaskLabelsUnderSwarmNames,
} from "../../../../Server/Utils/Telemetry/DockerSwarmTaskLabelNames";
import { JSONArray, JSONObject } from "../../../../Types/JSON";

function resourceMetricWith(attributes: Array<[string, string]>): JSONObject {
  return {
    resource: {
      attributes: attributes.map(
        ([key, value]: [string, string]): JSONObject => {
          return { key, value: { stringValue: value } };
        },
      ),
    },
    scopeMetrics: [],
  };
}

function attributeMap(resourceMetric: JSONObject): Record<string, string> {
  const attributes: JSONArray =
    ((resourceMetric["resource"] as JSONObject)?.["attributes"] as JSONArray) ||
    [];
  const out: Record<string, string> = {};
  for (const entry of attributes) {
    const obj: JSONObject = entry as JSONObject;
    const key: string = String(obj["key"]);
    const val: string = String((obj["value"] as JSONObject)?.["stringValue"]);
    out[key] = val;
  }
  return out;
}

describe("fileDockerSwarmTaskLabelsUnderSwarmNames", () => {
  test("maps container.label.com.docker.swarm.* onto docker.swarm.service.name and docker.swarm.node.id on a Swarm resource", () => {
    const sent: JSONObject = resourceMetricWith([
      [DOCKER_SWARM_CLUSTER_NAME_ATTRIBUTE, "prod-swarm"],
      ["container.name", "shop_api.1.x7y8z9abcdefghijklmnopqrs"],
      ["container.label.com.docker.swarm.service.name", "shop_api"],
      ["container.label.com.docker.swarm.node.id", "6b9e8xyl1u9e3jg1dyvq6ocb8"],
    ]);

    expect(fileDockerSwarmTaskLabelsUnderSwarmNames(sent)).toBe(true);
    expect(attributeMap(sent)).toEqual({
      "docker.swarm.cluster.name": "prod-swarm",
      "container.name": "shop_api.1.x7y8z9abcdefghijklmnopqrs",
      "container.label.com.docker.swarm.service.name": "shop_api",
      "container.label.com.docker.swarm.node.id": "6b9e8xyl1u9e3jg1dyvq6ocb8",
      "docker.swarm.service.name": "shop_api",
      "docker.swarm.node.id": "6b9e8xyl1u9e3jg1dyvq6ocb8",
    });
  });

  test("is idempotent once stamped", () => {
    const sent: JSONObject = resourceMetricWith([
      [DOCKER_SWARM_CLUSTER_NAME_ATTRIBUTE, "prod-swarm"],
      ["container.label.com.docker.swarm.service.name", "shop_api"],
    ]);

    expect(fileDockerSwarmTaskLabelsUnderSwarmNames(sent)).toBe(true);
    expect(fileDockerSwarmTaskLabelsUnderSwarmNames(sent)).toBe(false);
    expect(attributeMap(sent)["docker.swarm.service.name"]).toBe("shop_api");
  });

  test("does not overwrite an explicit docker.swarm.service.name or docker.swarm.node.id", () => {
    const sent: JSONObject = resourceMetricWith([
      [DOCKER_SWARM_CLUSTER_NAME_ATTRIBUTE, "prod-swarm"],
      ["docker.swarm.service.name", "explicit_service"],
      ["docker.swarm.node.id", "explicit_node"],
      ["container.label.com.docker.swarm.service.name", "label_service"],
      ["container.label.com.docker.swarm.node.id", "label_node"],
    ]);

    expect(fileDockerSwarmTaskLabelsUnderSwarmNames(sent)).toBe(false);
    expect(attributeMap(sent)["docker.swarm.service.name"]).toBe(
      "explicit_service",
    );
    expect(attributeMap(sent)["docker.swarm.node.id"]).toBe("explicit_node");
  });

  test("replaces an empty existing target attribute when container.label.* has a value", () => {
    const sent: JSONObject = resourceMetricWith([
      [DOCKER_SWARM_CLUSTER_NAME_ATTRIBUTE, "prod-swarm"],
      ["docker.swarm.service.name", "   "],
      ["container.label.com.docker.swarm.service.name", "shop_api"],
    ]);

    expect(fileDockerSwarmTaskLabelsUnderSwarmNames(sent)).toBe(true);
    const attrs: JSONArray = (sent["resource"] as JSONObject)[
      "attributes"
    ] as JSONArray;
    const serviceEntries: JSONArray = attrs.filter(
      (entry: unknown): boolean => {
        return (entry as JSONObject)["key"] === "docker.swarm.service.name";
      },
    );
    expect(serviceEntries).toEqual([
      {
        key: "docker.swarm.service.name",
        value: { stringValue: "shop_api" },
      },
    ]);
  });

  test("leaves standalone Docker hosts (no docker.swarm.cluster.name) untouched", () => {
    const sent: JSONObject = resourceMetricWith([
      ["host.name", "docker-host-1"],
      ["container.runtime", "docker"],
      ["container.label.com.docker.swarm.service.name", "shop_api"],
      ["container.label.com.docker.swarm.node.id", "6b9e8xyl1u9e3jg1dyvq6ocb8"],
    ]);

    expect(fileDockerSwarmTaskLabelsUnderSwarmNames(sent)).toBe(false);
    expect(attributeMap(sent)["docker.swarm.service.name"]).toBeUndefined();
    expect(attributeMap(sent)["docker.swarm.node.id"]).toBeUndefined();
  });

  test("leaves non-task containers and unrelated container.label.* attributes untouched", () => {
    const sent: JSONObject = resourceMetricWith([
      [DOCKER_SWARM_CLUSTER_NAME_ATTRIBUTE, "prod-swarm"],
      ["container.name", "oneuptime-docker-swarm-agent"],
      ["container.label.com.docker.compose.project", "infra"],
    ]);

    expect(fileDockerSwarmTaskLabelsUnderSwarmNames(sent)).toBe(false);
    expect(attributeMap(sent)["docker.swarm.service.name"]).toBeUndefined();
    expect(attributeMap(sent)["docker.swarm.node.id"]).toBeUndefined();
  });

  test("ignores blank label values and null/malformed payloads", () => {
    expect(fileDockerSwarmTaskLabelsUnderSwarmNames(null)).toBe(false);
    expect(fileDockerSwarmTaskLabelsUnderSwarmNames(undefined)).toBe(false);
    expect(fileDockerSwarmTaskLabelsUnderSwarmNames({})).toBe(false);
    expect(
      fileDockerSwarmTaskLabelsUnderSwarmNames(
        resourceMetricWith([
          [DOCKER_SWARM_CLUSTER_NAME_ATTRIBUTE, "   "],
          ["container.label.com.docker.swarm.service.name", "shop_api"],
        ]),
      ),
    ).toBe(false);
    expect(
      fileDockerSwarmTaskLabelsUnderSwarmNames(
        resourceMetricWith([
          [DOCKER_SWARM_CLUSTER_NAME_ATTRIBUTE, "prod-swarm"],
          ["container.label.com.docker.swarm.service.name", "  "],
          ["container.label.com.docker.swarm.node.id", ""],
        ]),
      ),
    ).toBe(false);
  });

  test("covers exactly the two Swarm task labels", () => {
    expect(DOCKER_SWARM_TASK_LABEL_ATTRIBUTE_NAMES).toEqual({
      "container.label.com.docker.swarm.service.name":
        "docker.swarm.service.name",
      "container.label.com.docker.swarm.node.id": "docker.swarm.node.id",
    });
  });
});
