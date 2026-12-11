import { CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX } from "../../../Types/DatabaseServer/DatabaseContainerClassifier";
import { JSONArray, JSONObject, JSONValue } from "../../../Types/JSON";

/*
 * A SWARM TASK'S LABELS UNDER THE NAMES ONEUPTIME READS (#13272).
 *
 * Collector 0.166.0 deprecates docker_stats' `container_labels_to_metric_labels`
 * in favour of `container_labels_to_resource_attributes`, which records every
 * copied container label as `container.label.<key>` on the resource.
 *
 * OneUptime's Docker Swarm Agent renames `container.label.com.docker.swarm.service.name`
 * and `container.label.com.docker.swarm.node.id` onto `docker.swarm.service.name`
 * and `docker.swarm.node.id` (matching `inventory-snapshot.sh` and every Swarm
 * monitor filter, alert template, health view and topology builder). A custom
 * collector — or any sender running `container_labels_to_resource_attributes`
 * without that transform — sends the `container.label.*` names directly.
 *
 * Before a Swarm resource's rows are built, ingest files those two
 * `container.label.*` attributes under `docker.swarm.service.name` and
 * `docker.swarm.node.id` when the resource belongs to a Swarm cluster
 * (`docker.swarm.cluster.name` is present) and the Swarm attribute is not
 * already set. Standalone Docker hosts (`DockerAgent`, which never sets
 * `docker.swarm.cluster.name`) are left untouched.
 *
 * Pure and in place: what is put here is what the rows are built from.
 */

export const DOCKER_SWARM_CLUSTER_NAME_ATTRIBUTE: string =
  "docker.swarm.cluster.name";

export const DOCKER_SWARM_TASK_LABEL_ATTRIBUTE_NAMES: Readonly<
  Record<string, string>
> = {
  [`${CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX}com.docker.swarm.service.name`]:
    "docker.swarm.service.name",
  [`${CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX}com.docker.swarm.node.id`]:
    "docker.swarm.node.id",
};

function keyOf(entry: JSONValue | undefined): string {
  const key: JSONValue | undefined =
    entry && typeof entry === "object" && !Array.isArray(entry)
      ? (entry as JSONObject)["key"]
      : undefined;
  return typeof key === "string" ? key : "";
}

function stringValueOf(entry: JSONValue | undefined): string | null {
  const value: JSONValue | undefined = (
    (entry as JSONObject | undefined)?.["value"] as JSONObject | undefined
  )?.["stringValue"];
  return typeof value === "string" && value.trim() ? value : null;
}

function listOf(value: JSONValue | undefined): JSONArray {
  return Array.isArray(value) ? (value as JSONArray) : [];
}

function findStringAttribute(
  attributes: JSONArray,
  key: string,
): string | null {
  for (const entry of attributes) {
    if (keyOf(entry) !== key) {
      continue;
    }
    const value: string | null = stringValueOf(entry);
    if (value !== null) {
      return value;
    }
  }
  return null;
}

/*
 * Puts a Docker Swarm task's `container.label.com.docker.swarm.*` resource
 * attributes (an OTLP ResourceMetrics) under `docker.swarm.service.name` and
 * `docker.swarm.node.id`, in place, when `docker.swarm.cluster.name` is
 * present and the target attribute is not already set. True when it wrote an
 * attribute; non-Swarm resources and resources without those labels go on as
 * they came.
 */
export function fileDockerSwarmTaskLabelsUnderSwarmNames(
  resourceMetric: JSONObject | null | undefined,
): boolean {
  if (!resourceMetric || typeof resourceMetric !== "object") {
    return false;
  }

  const resource: JSONValue | undefined = resourceMetric["resource"];
  const attributes: JSONArray = listOf(
    resource && typeof resource === "object" && !Array.isArray(resource)
      ? (resource as JSONObject)["attributes"]
      : undefined,
  );

  if (
    attributes.length === 0 ||
    findStringAttribute(attributes, DOCKER_SWARM_CLUSTER_NAME_ATTRIBUTE) ===
      null
  ) {
    return false;
  }

  let stamped: boolean = false;

  for (const [labelKey, swarmKey] of Object.entries(
    DOCKER_SWARM_TASK_LABEL_ATTRIBUTE_NAMES,
  )) {
    const value: string | null = findStringAttribute(attributes, labelKey);
    if (value === null) {
      continue;
    }
    if (findStringAttribute(attributes, swarmKey) !== null) {
      continue;
    }

    for (let i: number = attributes.length - 1; i >= 0; i--) {
      if (keyOf(attributes[i]) === swarmKey) {
        attributes.splice(i, 1);
      }
    }
    attributes.push({ key: swarmKey, value: { stringValue: value } });
    stamped = true;
  }

  return stamped;
}
