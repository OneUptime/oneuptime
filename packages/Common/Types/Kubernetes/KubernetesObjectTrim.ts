import { JSONObject } from "../JSON";
import { KUBECTL_LAST_APPLIED_ANNOTATION } from "./KubernetesInventoryExtractor";

/*
 * WHAT A KUBERNETES OBJECT'S RECORD IS STORED WITHOUT (#12489).
 *
 * Since #12451 the Kubernetes agent drops two things from every object
 * before it sends it (its transform/k8s-object-trim):
 * - metadata.managedFields, the API server's record of which client set
 *   which field;
 * - kubectl's copy of the manifest it last applied (the
 *   kubectl.kubernetes.io/last-applied-configuration annotation).
 * They were about a third of a pull, and nothing OneUptime reads needs
 * what it stores of them: the YAML tab hides managedFields, and the
 * last-applied annotation it showed is a copy of the manifest whose
 * fields the tab shows anyway (an upgraded agent's objects have had none
 * since #12451); the inventory never kept either, and the GitOps checks
 * read the cluster.
 *
 * An agent not yet upgraded still sends both, every five minutes, for
 * every object. Ingest drops them the same way, from the same places, so
 * a cluster's records are stored alike whatever agent it runs. Nothing
 * else in a record changes, and no other log is read.
 */

// The record attribute the k8sobjects receiver names the resource it read with.
export const KUBERNETES_OBJECT_RESOURCE_NAME_ATTRIBUTE: string =
  "k8s.resource.name";

// The API server's record of which client set which field.
export const KUBERNETES_MANAGED_FIELDS_KEY: string = "managedFields";

/*
 * Whether a log record is a Kubernetes object's, as the k8sobjects receiver
 * sends it: a pulled object, a watch record or an Event. The receiver names
 * the resource it read on each one; nothing else does.
 */
export function isKubernetesObjectLogRecord(
  attributes: Record<string, unknown> | null | undefined,
): boolean {
  if (!attributes || typeof attributes !== "object") {
    return false;
  }
  const resourceName: unknown =
    attributes[KUBERNETES_OBJECT_RESOURCE_NAME_ATTRIBUTE];
  return typeof resourceName === "string" && resourceName.trim().length > 0;
}

/*
 * Drop managedFields and kubectl's last-applied copy from a Kubernetes
 * object's log body, an OTLP AnyValue as it arrived, in place: from the
 * body's own metadata (a pulled object) and from its object's (a watch
 * record), as the agent's transform does. Anything else - another
 * annotation, a pod template's own annotations, the watch's type - is left
 * as it came, in its order. A body that is no map is left alone. Returns
 * whether anything was dropped.
 */
export function trimKubernetesObjectLogBody(body: unknown): boolean {
  const object: JSONObject | null = kvList(body);
  if (!object) {
    return false;
  }

  let trimmed: boolean = trimMetadata(object);

  const watched: JSONObject | null = kvList(entryValue(object, "object"));
  if (watched && trimMetadata(watched)) {
    trimmed = true;
  }

  return trimmed;
}

function trimMetadata(object: JSONObject): boolean {
  const metadata: JSONObject | null = kvList(entryValue(object, "metadata"));
  if (!metadata) {
    return false;
  }

  let trimmed: boolean = removeEntry(metadata, KUBERNETES_MANAGED_FIELDS_KEY);

  const annotations: JSONObject | null = kvList(
    entryValue(metadata, "annotations"),
  );
  if (
    annotations &&
    removeEntry(annotations, KUBECTL_LAST_APPLIED_ANNOTATION)
  ) {
    trimmed = true;
  }

  return trimmed;
}

// A map value's key-value list: OTLP JSON's kvlistValue, or protobufjs's kvlist_value.
function kvList(value: unknown): JSONObject | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  const list: unknown =
    (value as JSONObject)["kvlistValue"] ||
    (value as JSONObject)["kvlist_value"];
  if (!list || typeof list !== "object" || Array.isArray(list)) {
    return null;
  }
  return list as JSONObject;
}

function entriesOf(list: JSONObject): Array<JSONObject> | null {
  const values: unknown = list["values"];
  return Array.isArray(values) ? (values as Array<JSONObject>) : null;
}

function entryValue(list: JSONObject, key: string): unknown {
  for (const entry of entriesOf(list) || []) {
    if (entry && typeof entry === "object" && entry["key"] === key) {
      return entry["value"];
    }
  }
  return undefined;
}

// Take the key's entries out of the list, keeping the others in their order.
function removeEntry(list: JSONObject, key: string): boolean {
  const entries: Array<JSONObject> | null = entriesOf(list);
  if (!entries) {
    return false;
  }
  let removed: boolean = false;
  for (let index: number = entries.length - 1; index >= 0; index--) {
    const entry: JSONObject | undefined = entries[index];
    if (entry && typeof entry === "object" && entry["key"] === key) {
      entries.splice(index, 1);
      removed = true;
    }
  }
  return removed;
}
