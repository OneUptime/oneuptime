import { JSONObject } from "../JSON";
import {
  KubernetesNodeBenchmarkBlock,
  NODE_BENCHMARK_CONTAINER,
  isNodeBenchmarkPod,
  readNodeBenchmarkMessage,
} from "./KubernetesNodeBenchmark";
import { PodSecurity, readPodSecurity } from "./KubernetesPodSecurity";

/*
 * ============================================================
 * OTLP kvlistValue parsing helpers
 * ============================================================
 */

/**
 * Extract a value from an OTLP kvlistValue by key.
 * Returns the string/int value or nested kvlistValue as JSONObject.
 */
export function getKvValue(
  kvList: JSONObject | undefined,
  key: string,
): string | JSONObject | null {
  if (!kvList) {
    return null;
  }
  const values: Array<JSONObject> | undefined = kvList["values"] as
    | Array<JSONObject>
    | undefined;
  if (!values) {
    return null;
  }
  for (const entry of values) {
    if (entry["key"] === key) {
      const val: JSONObject | undefined = entry["value"] as
        | JSONObject
        | undefined;
      if (!val) {
        return null;
      }
      // Handle both camelCase (JSON encoding) and snake_case (protobuf via protobufjs)
      if (val["stringValue"] !== undefined) {
        return val["stringValue"] as string;
      }
      if (val["string_value"] !== undefined) {
        return val["string_value"] as string;
      }
      if (val["intValue"] !== undefined) {
        return String(val["intValue"]);
      }
      if (val["int_value"] !== undefined) {
        return String(val["int_value"]);
      }
      if (val["boolValue"] !== undefined) {
        return String(val["boolValue"]);
      }
      if (val["bool_value"] !== undefined) {
        return String(val["bool_value"]);
      }
      if (val["kvlistValue"]) {
        return val["kvlistValue"] as JSONObject;
      }
      if (val["kvlist_value"]) {
        return val["kvlist_value"] as JSONObject;
      }
      if (val["arrayValue"]) {
        return val["arrayValue"] as JSONObject;
      }
      if (val["array_value"]) {
        return val["array_value"] as JSONObject;
      }
      return null;
    }
  }
  return null;
}

/**
 * Extract a string value from an OTLP kvlistValue by key.
 */
export function getKvStringValue(
  kvList: JSONObject | undefined,
  key: string,
): string {
  const val: string | JSONObject | null = getKvValue(kvList, key);
  if (typeof val === "string") {
    return val;
  }
  return "";
}

/**
 * Extract a nested kvlist value (parent → child).
 */
export function getNestedKvValue(
  kvList: JSONObject | undefined,
  parentKey: string,
  childKey: string,
): string {
  const parent: string | JSONObject | null = getKvValue(kvList, parentKey);
  if (!parent || typeof parent === "string") {
    return "";
  }
  return getKvStringValue(parent, childKey);
}

/**
 * Convert a kvlistValue to a flat Record<string, string> (for labels, annotations, env).
 */
export function getKvListAsRecord(
  kvList: JSONObject | undefined,
): Record<string, string> {
  const result: Record<string, string> = {};
  if (!kvList) {
    return result;
  }
  const values: Array<JSONObject> | undefined = kvList["values"] as
    | Array<JSONObject>
    | undefined;
  if (!values) {
    return result;
  }
  for (const entry of values) {
    const key: string = (entry["key"] as string) || "";
    const val: JSONObject | undefined = entry["value"] as
      | JSONObject
      | undefined;
    if (key && val) {
      if (val["stringValue"] !== undefined) {
        result[key] = val["stringValue"] as string;
      } else if (val["string_value"] !== undefined) {
        result[key] = val["string_value"] as string;
      } else if (val["intValue"] !== undefined) {
        result[key] = String(val["intValue"]);
      } else if (val["int_value"] !== undefined) {
        result[key] = String(val["int_value"]);
      } else if (val["boolValue"] !== undefined) {
        result[key] = String(val["boolValue"]);
      } else if (val["bool_value"] !== undefined) {
        result[key] = String(val["bool_value"]);
      }
    }
  }
  return result;
}

/**
 * Convert an OTLP arrayValue to an array of JSONObjects (kvlistValues).
 */
export function getArrayValues(
  arrayValue: JSONObject | undefined,
): Array<JSONObject> {
  if (!arrayValue) {
    return [];
  }
  const values: Array<JSONObject> | undefined = arrayValue["values"] as
    | Array<JSONObject>
    | undefined;
  if (!values) {
    return [];
  }
  return values
    .map((item: JSONObject) => {
      if (item["kvlistValue"]) {
        return item["kvlistValue"] as JSONObject;
      }
      if (item["kvlist_value"]) {
        return item["kvlist_value"] as JSONObject;
      }
      if (item["stringValue"]) {
        return item as JSONObject;
      }
      if (item["string_value"]) {
        return item as JSONObject;
      }
      return null;
    })
    .filter(Boolean) as Array<JSONObject>;
}

/*
 * A list of strings an object holds under a key ("finalizers": ["kubernetes"]),
 * in order; blanks and values of any other type left out.
 */
export function getKvStringList(
  kvList: JSONObject | undefined,
  key: string,
): Array<string> {
  const arrayValue: string | JSONObject | null = getKvValue(kvList, key);
  if (!arrayValue || typeof arrayValue === "string") {
    return [];
  }
  const values: unknown = arrayValue["values"];
  if (!Array.isArray(values)) {
    return [];
  }
  const strings: Array<string> = [];
  for (const value of values) {
    const item: JSONObject =
      value && typeof value === "object" ? (value as JSONObject) : {};
    const text: unknown = item["stringValue"] ?? item["string_value"];
    if (typeof text === "string" && text.trim()) {
      strings.push(text.trim());
    }
  }
  return strings;
}

// How many items an OTLP arrayValue holds, whatever their type; 0 for none.
export function countArrayValues(value: string | JSONObject | null): number {
  if (!value || typeof value === "string") {
    return 0;
  }
  const values: unknown = value["values"];
  return Array.isArray(values) ? values.length : 0;
}

/**
 * Recursively convert an OTLP value wrapper to a plain JavaScript value.
 * Handles stringValue, intValue, boolValue, kvlistValue, and arrayValue.
 */
function convertOtlpValue(valueWrapper: JSONObject): unknown {
  // Handle both camelCase (JSON encoding) and snake_case (protobuf via protobufjs)
  if (valueWrapper["stringValue"] !== undefined) {
    return valueWrapper["stringValue"];
  }
  if (valueWrapper["string_value"] !== undefined) {
    return valueWrapper["string_value"];
  }
  if (valueWrapper["intValue"] !== undefined) {
    return Number(valueWrapper["intValue"]);
  }
  if (valueWrapper["int_value"] !== undefined) {
    return Number(valueWrapper["int_value"]);
  }
  if (valueWrapper["boolValue"] !== undefined) {
    return valueWrapper["boolValue"];
  }
  if (valueWrapper["bool_value"] !== undefined) {
    return valueWrapper["bool_value"];
  }
  if (valueWrapper["doubleValue"] !== undefined) {
    return Number(valueWrapper["doubleValue"]);
  }
  if (valueWrapper["double_value"] !== undefined) {
    return Number(valueWrapper["double_value"]);
  }
  if (valueWrapper["kvlistValue"]) {
    return kvListToPlainObject(valueWrapper["kvlistValue"] as JSONObject);
  }
  if (valueWrapper["kvlist_value"]) {
    return kvListToPlainObject(valueWrapper["kvlist_value"] as JSONObject);
  }
  if (valueWrapper["arrayValue"]) {
    return convertOtlpArray(valueWrapper["arrayValue"] as JSONObject);
  }
  if (valueWrapper["array_value"]) {
    return convertOtlpArray(valueWrapper["array_value"] as JSONObject);
  }
  return null;
}

/**
 * Convert an OTLP arrayValue to a plain JavaScript array.
 */
function convertOtlpArray(arrayValue: JSONObject): Array<unknown> {
  const values: Array<JSONObject> | undefined = arrayValue["values"] as
    | Array<JSONObject>
    | undefined;
  if (!values) {
    return [];
  }
  return values.map((item: JSONObject) => {
    // Each item in arrayValue.values is a value wrapper
    return convertOtlpValue(item);
  });
}

/**
 * Convert an OTLP kvlistValue (nested key-value structure) to a plain
 * JavaScript object. This preserves the full original K8s manifest structure.
 */
export function kvListToPlainObject(
  kvList: JSONObject | undefined,
): Record<string, unknown> {
  const result: Record<string, unknown> = {};
  if (!kvList) {
    return result;
  }
  const values: Array<JSONObject> | undefined = kvList["values"] as
    | Array<JSONObject>
    | undefined;
  if (!values) {
    return result;
  }
  for (const entry of values) {
    const key: string = (entry["key"] as string) || "";
    const val: JSONObject | undefined = entry["value"] as
      | JSONObject
      | undefined;
    if (key && val) {
      result[key] = convertOtlpValue(val);
    }
  }
  return result;
}

/*
 * ============================================================
 * TypeScript interfaces for parsed K8s objects
 * ============================================================
 */

export interface KubernetesObjectMetadata {
  name: string;
  namespace: string;
  uid: string;
  /*
   * Which version of the object this is: the API server changes it on
   * every change, spec or status, and on nothing else. Opaque - compare it
   * only for equality. Empty when the record did not carry one.
   */
  resourceVersion?: string | undefined;
  creationTimestamp: string;
  labels: Record<string, string>;
  annotations: Record<string, string>;
  ownerReferences: Array<{
    kind: string;
    name: string;
    uid: string;
  }>;
}

export interface KubernetesContainerEnvVar {
  name: string;
  value: string; // Direct value, or description like "<Secret: my-secret/key>"
}

export interface KubernetesContainerPort {
  name: string;
  containerPort: number;
  protocol: string;
}

export interface KubernetesContainerSpec {
  name: string;
  image: string;
  command: Array<string>;
  args: Array<string>;
  env: Array<KubernetesContainerEnvVar>;
  ports: Array<KubernetesContainerPort>;
  resources: {
    requests: Record<string, string>;
    limits: Record<string, string>;
  };
  volumeMounts: Array<{
    name: string;
    mountPath: string;
    readOnly: boolean;
  }>;
}

export interface KubernetesCondition {
  type: string;
  status: string;
  reason: string;
  message: string;
  lastTransitionTime: string;
}

export interface KubernetesContainerStatus {
  name: string;
  ready: boolean;
  restartCount: number;
  state: string;
  reason: string;
  image: string;
  /*
   * What the kubelet says about the current state, as it wrote it: why a
   * container waits ("Back-off pulling image ...") or ended. Kept short
   * (KUBERNETES_STATUS_MESSAGE_MAX_LENGTH). Optional: objects stored before
   * these were read have none.
   */
  message?: string | undefined;
  // The current state's exit code, while it is terminated.
  exitCode?: number | null | undefined;
  // When the current state began: a running container's start.
  startedAt?: string | undefined;
  /*
   * How the container's previous run ended (status.lastState.terminated) -
   * the "Last State" kubectl describe shows: OOMKilled, Error, Completed;
   * its exit code; and when it ended. A container in CrashLoopBackOff waits
   * with no reason of its own: this is why it keeps crashing.
   */
  lastTerminationReason?: string | undefined;
  lastTerminationExitCode?: number | null | undefined;
  lastTerminatedAt?: string | undefined;
}

/*
 * The longest message from the kubelet or the scheduler an object keeps: a
 * pull error can run to kilobytes of registry response, and the pages show
 * two lines of it.
 */
export const KUBERNETES_STATUS_MESSAGE_MAX_LENGTH: number = 1024;

export function shortenKubernetesMessage(message: string): string {
  const trimmed: string = message.trim();

  if (trimmed.length <= KUBERNETES_STATUS_MESSAGE_MAX_LENGTH) {
    return trimmed;
  }

  return `${trimmed.substring(0, KUBERNETES_STATUS_MESSAGE_MAX_LENGTH - 1)}…`;
}

export interface KubernetesPodObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    containers: Array<KubernetesContainerSpec>;
    initContainers: Array<KubernetesContainerSpec>;
    serviceAccountName: string;
    nodeName: string;
    nodeSelector: Record<string, string>;
    tolerations: Array<{
      key: string;
      operator: string;
      value: string;
      effect: string;
    }>;
    volumes: Array<{
      name: string;
      type: string;
      source: string;
    }>;
    /*
     * What the pod says about its own security (#9627): its security
     * contexts, host namespaces, token automounting and the secrets its
     * containers read, for the cluster's Compliance page
     * (KubernetesPodSecurity). Optional: pods stored before it have none.
     */
    security?: PodSecurity | undefined;
    /*
     * What kube-bench found on the pod's node, for one of the chart's
     * kube-bench pods that finished (#9873; KubernetesNodeBenchmark).
     */
    nodeBenchmark?: KubernetesNodeBenchmarkBlock | undefined;
  };
  status: {
    phase: string;
    podIP: string;
    hostIP: string;
    qosClass: string;
    conditions: Array<KubernetesCondition>;
    containerStatuses: Array<KubernetesContainerStatus>;
    initContainerStatuses: Array<KubernetesContainerStatus>;
    /*
     * Why the pod is in its phase, when Kubernetes says: "Evicted" with
     * "The node was low on resource: memory.", "NodeLost", "Shutdown".
     * Optional: pods stored before these were read have none.
     */
    reason?: string | undefined;
    message?: string | undefined;
    // When the kubelet started the pod.
    startTime?: string | undefined;
  };
}

export interface KubernetesNodeTaint {
  key: string;
  value: string;
  effect: string;
}

export interface KubernetesNodeObject {
  metadata: KubernetesObjectMetadata;
  /*
   * Whether new pods may land on it: `kubectl cordon` sets unschedulable,
   * and a drain or the node controller add taints. Optional: nodes stored
   * before this was read have no spec.
   */
  spec?:
    | {
        unschedulable: boolean;
        taints: Array<KubernetesNodeTaint>;
        /*
         * Which machine of its cloud this node is, as the cloud controller
         * manager wrote it: `openstack:///<instance UUID>`, `aws:///<zone>/<id>`.
         * Absent on a node no cloud provider set up.
         */
        providerID?: string | undefined;
      }
    | undefined;
  status: {
    conditions: Array<KubernetesCondition>;
    nodeInfo: {
      osImage: string;
      kernelVersion: string;
      containerRuntimeVersion: string;
      kubeletVersion: string;
      architecture: string;
      operatingSystem: string;
    };
    allocatable: Record<string, string>;
    capacity: Record<string, string>;
    addresses: Array<{ type: string; address: string }>;
  };
}

export interface KubernetesDeploymentObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    replicas: number;
    strategy: string;
    selector: Record<string, string>;
    // `kubectl rollout pause`. Optional: stored before it was read.
    paused?: boolean | undefined;
    /*
     * What its pod template says about its pods' security (#9880): the
     * block a pod keeps, scored while the workload runs no pod
     * (readPodTemplateSecurity). Optional: stored before it was read.
     */
    security?: PodSecurity | undefined;
  };
  status: {
    replicas: number;
    readyReplicas: number;
    availableReplicas: number;
    unavailableReplicas: number;
    conditions: Array<KubernetesCondition>;
    // Replicas already on the newest pod template: a rollout's progress.
    updatedReplicas?: number | undefined;
  };
}

export interface KubernetesStatefulSetObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    replicas: number;
    serviceName: string;
    podManagementPolicy: string;
    updateStrategy: string;
    /*
     * What its pod template says about its pods' security (#9880): the
     * block a pod keeps, scored while the workload runs no pod
     * (readPodTemplateSecurity). Optional: stored before it was read.
     */
    security?: PodSecurity | undefined;
  };
  status: {
    replicas: number;
    readyReplicas: number;
    currentReplicas: number;
    /*
     * A rollout's progress: replicas on the update revision, and the two
     * revisions, which differ while an update is under way. Optional:
     * stored before they were read.
     */
    updatedReplicas?: number | undefined;
    availableReplicas?: number | undefined;
    currentRevision?: string | undefined;
    updateRevision?: string | undefined;
  };
}

export interface KubernetesDaemonSetObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    updateStrategy: string;
    /*
     * What its pod template says about its pods' security (#9880): the
     * block a pod keeps, scored while the workload runs no pod
     * (readPodTemplateSecurity). Optional: stored before it was read.
     */
    security?: PodSecurity | undefined;
  };
  status: {
    desiredNumberScheduled: number;
    currentNumberScheduled: number;
    numberReady: number;
    numberMisscheduled: number;
    numberAvailable: number;
    // Nodes running the newest pod template; fewer while a rollout runs.
    updatedNumberScheduled?: number | undefined;
    numberUnavailable?: number | undefined;
  };
}

/*
 * A ReplicaSet (#9880): a Deployment's revisions are its own, and their
 * pods are the Deployment's, so the inventory reads one for its template
 * only when nothing owns it.
 */
export interface KubernetesReplicaSetObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    replicas: number;
    selector: Record<string, string>;
    /*
     * What its pod template says about its pods' security (#9880): the
     * block a pod keeps, scored while the workload runs no pod
     * (readPodTemplateSecurity). Optional: stored before it was read.
     */
    security?: PodSecurity | undefined;
  };
  status: {
    replicas: number;
    readyReplicas: number;
    availableReplicas: number;
  };
}

export interface KubernetesJobObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    completions: number;
    parallelism: number;
    backoffLimit: number;
    /*
     * What its pod template says about its pods' security (#9880): the
     * block a pod keeps, scored while the workload runs no pod
     * (readPodTemplateSecurity). Optional: stored before it was read.
     */
    security?: PodSecurity | undefined;
  };
  status: {
    active: number;
    succeeded: number;
    failed: number;
    startTime: string;
    completionTime: string;
    conditions: Array<KubernetesCondition>;
  };
}

export interface KubernetesCronJobObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    schedule: string;
    suspend: boolean;
    concurrencyPolicy: string;
    successfulJobsHistoryLimit: number;
    failedJobsHistoryLimit: number;
    /*
     * What its Jobs' pod template says about their pods' security (#9880),
     * read from spec.jobTemplate.spec.template: scored between runs, once
     * its finished Jobs and their pods are cleaned up. Optional: stored
     * before it was read.
     */
    security?: PodSecurity | undefined;
  };
  status: {
    lastScheduleTime: string;
    activeCount: number;
    // When a run last succeeded. Optional: stored before it was read.
    lastSuccessfulTime?: string | undefined;
  };
}

export interface KubernetesNamespaceObject {
  metadata: KubernetesObjectMetadata;
  /*
   * What must finish before a namespace that is being deleted is gone: the
   * namespace controller's own finalizer (spec.finalizers, "kubernetes"),
   * then any an operator put on the namespace itself (metadata.finalizers).
   * Optional: namespaces stored before these were read have none.
   */
  spec?: {
    finalizers: Array<string>;
  };
  status: {
    phase: string;
    /*
     * While it is deleted, why it is still there: the namespace
     * controller's NamespaceContentRemaining, NamespaceFinalizersRemaining
     * and NamespaceDeletion*Failure conditions, with Kubernetes' messages.
     * Optional, as spec is.
     */
    conditions?: Array<KubernetesCondition> | undefined;
  };
}

export interface KubernetesPVCObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    accessModes: Array<string>;
    storageClassName: string;
    volumeName: string;
    /*
     * "Filesystem" or "Block": a raw block device has no filesystem, so the
     * kubelet reports no usage for it. Optional: claims stored before it
     * was read have none, and Kubernetes leaves it out for Filesystem.
     */
    volumeMode?: string | undefined;
    resources: {
      requests: {
        storage: string;
      };
    };
  };
  status: {
    phase: string; // Bound, Pending, Lost
    capacity: {
      storage: string;
    };
  };
}

export interface KubernetesPVObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    capacity: {
      storage: string;
    };
    accessModes: Array<string>;
    storageClassName: string;
    persistentVolumeReclaimPolicy: string;
    claimRef: {
      name: string;
      namespace: string;
    };
  };
  status: {
    phase: string; // Available, Bound, Released, Failed
  };
}

export interface KubernetesHPAMetricSpec {
  type: string;
  resourceName: string;
  targetType: string;
  targetValue: string;
}

export interface KubernetesHPACondition {
  type: string;
  status: string;
  reason: string;
  message: string;
  lastTransitionTime: string;
}

export interface KubernetesHPAObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    minReplicas: number;
    maxReplicas: number;
    scaleTargetRef: {
      kind: string;
      name: string;
    };
    metrics: Array<KubernetesHPAMetricSpec>;
  };
  status: {
    currentReplicas: number;
    desiredReplicas: number;
    conditions: Array<KubernetesHPACondition>;
  };
}

export interface KubernetesServicePort {
  name: string;
  protocol: string;
  port: number;
  // The pod's port: a number or a port name, as written.
  targetPort: string;
  // 0 unless the Service opens one.
  nodePort: number;
}

export interface KubernetesServiceObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    // ClusterIP, NodePort, LoadBalancer or ExternalName.
    type: string;
    // An IP, "None" for a headless Service, or "" for an ExternalName.
    clusterIP: string;
    externalName: string;
    sessionAffinity: string;
    // The pods it sends traffic to: a plain label map, like a Pod's labels.
    selector: Record<string, string>;
    ports: Array<KubernetesServicePort>;
  };
  status: {
    // A LoadBalancer's addresses, each a hostname or an IP.
    loadBalancerIngress: Array<string>;
  };
}

export interface KubernetesVPAContainerRecommendation {
  containerName: string;
  target: Record<string, string>;
  lowerBound: Record<string, string>;
  upperBound: Record<string, string>;
}

export interface KubernetesVPAObject {
  metadata: KubernetesObjectMetadata;
  spec: {
    targetRef: {
      kind: string;
      name: string;
    };
    updatePolicy: {
      updateMode: string;
    };
    resourcePolicy: string;
  };
  status: {
    recommendation: {
      containerRecommendations: Array<KubernetesVPAContainerRecommendation>;
    };
  };
}

/*
 * ============================================================
 * Parsers
 * ============================================================
 */

export function parseMetadata(kvList: JSONObject): KubernetesObjectMetadata {
  const labelsKvList: string | JSONObject | null = getKvValue(kvList, "labels");
  const annotationsKvList: string | JSONObject | null = getKvValue(
    kvList,
    "annotations",
  );
  const ownerRefsArrayValue: string | JSONObject | null = getKvValue(
    kvList,
    "ownerReferences",
  );

  const ownerReferences: Array<{
    kind: string;
    name: string;
    uid: string;
  }> = [];
  if (ownerRefsArrayValue && typeof ownerRefsArrayValue !== "string") {
    const refs: Array<JSONObject> = getArrayValues(ownerRefsArrayValue);
    for (const ref of refs) {
      ownerReferences.push({
        kind: getKvStringValue(ref, "kind"),
        name: getKvStringValue(ref, "name"),
        uid: getKvStringValue(ref, "uid"),
      });
    }
  }

  return {
    name: getKvStringValue(kvList, "name"),
    namespace: getKvStringValue(kvList, "namespace"),
    uid: getKvStringValue(kvList, "uid"),
    resourceVersion: getKvStringValue(kvList, "resourceVersion"),
    creationTimestamp: getKvStringValue(kvList, "creationTimestamp"),
    labels:
      labelsKvList && typeof labelsKvList !== "string"
        ? getKvListAsRecord(labelsKvList)
        : {},
    annotations:
      annotationsKvList && typeof annotationsKvList !== "string"
        ? getKvListAsRecord(annotationsKvList)
        : {},
    ownerReferences,
  };
}

/*
 * WHAT A WORKLOAD'S POD TEMPLATE SAYS ABOUT ITS PODS' SECURITY (#9880).
 *
 * A Deployment or StatefulSet scaled to zero, a CronJob between runs or a
 * DaemonSet whose node selector matches no node runs no pod, so the
 * cluster's Compliance page, which scores pods, had nothing of it to score:
 * a privileged CronJob that runs at night passed by day. The agent sends
 * each workload whole, pod template included, so its template is read into
 * the same compact block a pod keeps (KubernetesPodSecurity.readPodSecurity),
 * from the template's spec and its annotations (AppArmor's, before the
 * field): at spec.template for a Deployment, StatefulSet, DaemonSet,
 * ReplicaSet, Job or DeploymentConfig, and at spec.jobTemplate.spec.template
 * for a CronJob. None when the object holds no template: not evaluated,
 * rather than a template that sets nothing.
 */
export const POD_TEMPLATE_PATH: ReadonlyArray<string> = ["template"];

export const CRON_JOB_POD_TEMPLATE_PATH: ReadonlyArray<string> = [
  "jobTemplate",
  "spec",
  "template",
];

export function readPodTemplateSecurity(
  specKv: string | JSONObject | null | undefined,
  templatePath: ReadonlyArray<string> = POD_TEMPLATE_PATH,
): PodSecurity | undefined {
  let templateKv: string | JSONObject | null | undefined = specKv;

  for (const key of templatePath) {
    if (!templateKv || typeof templateKv === "string") {
      return undefined;
    }

    templateKv = getKvValue(templateKv, key);
  }

  if (!templateKv || typeof templateKv === "string") {
    return undefined;
  }

  const podSpecKv: string | JSONObject | null = getKvValue(templateKv, "spec");

  if (!podSpecKv || typeof podSpecKv === "string") {
    return undefined;
  }

  const metadataKv: string | JSONObject | null = getKvValue(
    templateKv,
    "metadata",
  );

  return readPodSecurity(
    kvListToPlainObject(podSpecKv),
    metadataKv && typeof metadataKv !== "string"
      ? parseMetadata(metadataKv).annotations
      : {},
  );
}

// The block, on a workload's stored spec only when its template was read.
function withTemplateSecurity(security: PodSecurity | undefined): {
  security?: PodSecurity;
} {
  return security ? { security } : {};
}

function parseContainerEnv(
  envArrayValue: JSONObject | null,
): Array<KubernetesContainerEnvVar> {
  if (!envArrayValue || typeof envArrayValue === "string") {
    return [];
  }
  const envItems: Array<JSONObject> = getArrayValues(envArrayValue);
  const result: Array<KubernetesContainerEnvVar> = [];

  for (const envKvList of envItems) {
    const name: string = getKvStringValue(envKvList, "name");
    const directValue: string = getKvStringValue(envKvList, "value");

    if (directValue) {
      result.push({ name, value: directValue });
    } else {
      // Check for valueFrom (secretKeyRef, configMapKeyRef, fieldRef)
      const valueFrom: string | JSONObject | null = getKvValue(
        envKvList,
        "valueFrom",
      );
      if (valueFrom && typeof valueFrom !== "string") {
        const secretRef: string | JSONObject | null = getKvValue(
          valueFrom,
          "secretKeyRef",
        );
        const configMapRef: string | JSONObject | null = getKvValue(
          valueFrom,
          "configMapKeyRef",
        );
        const fieldRef: string | JSONObject | null = getKvValue(
          valueFrom,
          "fieldRef",
        );

        if (secretRef && typeof secretRef !== "string") {
          const secretName: string = getKvStringValue(secretRef, "name");
          const secretKey: string = getKvStringValue(secretRef, "key");
          result.push({
            name,
            value: `<Secret: ${secretName}/${secretKey}>`,
          });
        } else if (configMapRef && typeof configMapRef !== "string") {
          const cmName: string = getKvStringValue(configMapRef, "name");
          const cmKey: string = getKvStringValue(configMapRef, "key");
          result.push({
            name,
            value: `<ConfigMap: ${cmName}/${cmKey}>`,
          });
        } else if (fieldRef && typeof fieldRef !== "string") {
          const fieldPath: string = getKvStringValue(fieldRef, "fieldPath");
          result.push({ name, value: `<FieldRef: ${fieldPath}>` });
        } else {
          result.push({ name, value: "<from valueFrom>" });
        }
      } else {
        result.push({ name, value: directValue || "" });
      }
    }
  }
  return result;
}

function parseContainerSpec(kvList: JSONObject): KubernetesContainerSpec {
  const portsArrayValue: string | JSONObject | null = getKvValue(
    kvList,
    "ports",
  );
  const ports: Array<KubernetesContainerPort> = [];
  if (portsArrayValue && typeof portsArrayValue !== "string") {
    const portItems: Array<JSONObject> = getArrayValues(portsArrayValue);
    for (const portKv of portItems) {
      ports.push({
        name: getKvStringValue(portKv, "name"),
        containerPort: parseInt(getKvStringValue(portKv, "containerPort")) || 0,
        protocol: getKvStringValue(portKv, "protocol") || "TCP",
      });
    }
  }

  const envArrayValue: string | JSONObject | null = getKvValue(kvList, "env");
  const env: Array<KubernetesContainerEnvVar> = parseContainerEnv(
    envArrayValue as JSONObject | null,
  );

  const volumeMountsArray: string | JSONObject | null = getKvValue(
    kvList,
    "volumeMounts",
  );
  const volumeMounts: Array<{
    name: string;
    mountPath: string;
    readOnly: boolean;
  }> = [];
  if (volumeMountsArray && typeof volumeMountsArray !== "string") {
    const mountItems: Array<JSONObject> = getArrayValues(volumeMountsArray);
    for (const mountKv of mountItems) {
      volumeMounts.push({
        name: getKvStringValue(mountKv, "name"),
        mountPath: getKvStringValue(mountKv, "mountPath"),
        readOnly: getKvStringValue(mountKv, "readOnly") === "true",
      });
    }
  }

  const resourcesKv: string | JSONObject | null = getKvValue(
    kvList,
    "resources",
  );
  let requests: Record<string, string> = {};
  let limits: Record<string, string> = {};
  if (resourcesKv && typeof resourcesKv !== "string") {
    const reqKv: string | JSONObject | null = getKvValue(
      resourcesKv,
      "requests",
    );
    const limKv: string | JSONObject | null = getKvValue(resourcesKv, "limits");
    if (reqKv && typeof reqKv !== "string") {
      requests = getKvListAsRecord(reqKv);
    }
    if (limKv && typeof limKv !== "string") {
      limits = getKvListAsRecord(limKv);
    }
  }

  const commandArray: string | JSONObject | null = getKvValue(
    kvList,
    "command",
  );
  const command: Array<string> = [];
  if (commandArray && typeof commandArray !== "string") {
    const cmdValues: Array<JSONObject> =
      (commandArray["values"] as Array<JSONObject>) || [];
    for (const v of cmdValues) {
      if (v["stringValue"]) {
        command.push(v["stringValue"] as string);
      }
    }
  }

  const argsArray: string | JSONObject | null = getKvValue(kvList, "args");
  const args: Array<string> = [];
  if (argsArray && typeof argsArray !== "string") {
    const argValues: Array<JSONObject> =
      (argsArray["values"] as Array<JSONObject>) || [];
    for (const v of argValues) {
      if (v["stringValue"]) {
        args.push(v["stringValue"] as string);
      }
    }
  }

  return {
    name: getKvStringValue(kvList, "name"),
    image: getKvStringValue(kvList, "image"),
    command,
    args,
    env,
    ports,
    resources: { requests, limits },
    volumeMounts,
  };
}

export function parseConditions(
  conditionsArrayValue: JSONObject | null,
): Array<KubernetesCondition> {
  if (!conditionsArrayValue) {
    return [];
  }
  const items: Array<JSONObject> = getArrayValues(conditionsArrayValue);
  return items.map((kvList: JSONObject) => {
    return {
      type: getKvStringValue(kvList, "type"),
      status: getKvStringValue(kvList, "status"),
      reason: getKvStringValue(kvList, "reason"),
      message: getKvStringValue(kvList, "message"),
      lastTransitionTime: getKvStringValue(kvList, "lastTransitionTime"),
    };
  });
}

/*
 * A container state as the API writes it: a kvlist with one key - running,
 * waiting or terminated - whose value holds the state's details (a
 * waiting reason and message; a terminated exit code, reason and finish
 * time). Null when there is no state (a lastState of a container that
 * never restarted is empty).
 */
interface ParsedContainerState {
  state: string;
  reason: string;
  message: string;
  exitCode: number | null;
  startedAt: string;
  finishedAt: string;
}

function parseContainerState(
  stateKv: string | JSONObject | null,
): ParsedContainerState | null {
  if (!stateKv || typeof stateKv === "string") {
    return null;
  }

  const stateValues: Array<JSONObject> | undefined = stateKv["values"] as
    | Array<JSONObject>
    | undefined;

  if (!stateValues || stateValues.length === 0 || !stateValues[0]) {
    return null;
  }

  const state: string = (stateValues[0]["key"] as string) || "";

  if (!state) {
    return null;
  }

  const stateDetail: JSONObject | undefined = stateValues[0]["value"] as
    | JSONObject
    | undefined;
  const detail: JSONObject | undefined = stateDetail
    ? ((stateDetail["kvlistValue"] || stateDetail["kvlist_value"]) as
        | JSONObject
        | undefined)
    : undefined;

  const exitCodeText: string = detail
    ? getKvStringValue(detail, "exitCode")
    : "";
  const exitCode: number = parseInt(exitCodeText);

  return {
    state: state,
    reason: detail ? getKvStringValue(detail, "reason") : "",
    message: detail
      ? shortenKubernetesMessage(getKvStringValue(detail, "message"))
      : "",
    exitCode: exitCodeText && Number.isFinite(exitCode) ? exitCode : null,
    startedAt: detail ? getKvStringValue(detail, "startedAt") : "",
    finishedAt: detail ? getKvStringValue(detail, "finishedAt") : "",
  };
}

/*
 * What kube-bench found on its node (#9873): the chart's kube-bench pods
 * write it as their kube-bench container's termination message, which this
 * reads whole - the container's message the pages show is cut to a kilobyte
 * (shortenKubernetesMessage) - into a block of the pod's spec
 * (KubernetesNodeBenchmark). Null for a container still running, and for a
 * message that is not the chart's.
 */
function readPodNodeBenchmark(
  statusKv: JSONObject,
): KubernetesNodeBenchmarkBlock | null {
  const statuses: string | JSONObject | null = getKvValue(
    statusKv,
    "containerStatuses",
  );

  if (!statuses || typeof statuses === "string") {
    return null;
  }

  for (const kvList of getArrayValues(statuses)) {
    if (getKvStringValue(kvList, "name") !== NODE_BENCHMARK_CONTAINER) {
      continue;
    }

    const stateKv: string | JSONObject | null = getKvValue(kvList, "state");
    const stateValues: Array<JSONObject> | undefined =
      stateKv && typeof stateKv !== "string"
        ? (stateKv["values"] as Array<JSONObject> | undefined)
        : undefined;
    const state: JSONObject | undefined = stateValues?.[0];

    if (!state || state["key"] !== "terminated") {
      return null;
    }

    const value: JSONObject | undefined = state["value"] as
      | JSONObject
      | undefined;
    const detail: JSONObject | undefined = value
      ? ((value["kvlistValue"] || value["kvlist_value"]) as
          | JSONObject
          | undefined)
      : undefined;

    if (!detail) {
      return null;
    }

    return readNodeBenchmarkMessage(
      getKvStringValue(detail, "message"),
      getKvStringValue(detail, "finishedAt") || undefined,
    );
  }

  return null;
}

function parseContainerStatuses(
  statusesArrayValue: JSONObject | null,
): Array<KubernetesContainerStatus> {
  if (!statusesArrayValue) {
    return [];
  }
  const items: Array<JSONObject> = getArrayValues(statusesArrayValue);
  return items.map((kvList: JSONObject) => {
    // state is a kvlist with one key (running/waiting/terminated)
    const current: ParsedContainerState | null = parseContainerState(
      getKvValue(kvList, "state"),
    );
    /*
     * How the previous run ended. Only a terminated last state says
     * anything: the kubelet keeps it until the container ends again.
     */
    const last: ParsedContainerState | null = parseContainerState(
      getKvValue(kvList, "lastState"),
    );
    const lastTerminated: ParsedContainerState | null =
      last && last.state === "terminated" ? last : null;

    const status: KubernetesContainerStatus = {
      name: getKvStringValue(kvList, "name"),
      ready: getKvStringValue(kvList, "ready") === "true",
      restartCount: parseInt(getKvStringValue(kvList, "restartCount")) || 0,
      state: current?.state || "Unknown",
      reason: current?.reason || "",
      image: getKvStringValue(kvList, "image"),
    };

    if (current?.message) {
      status.message = current.message;
    }
    if (
      current &&
      current.state === "terminated" &&
      current.exitCode !== null
    ) {
      status.exitCode = current.exitCode;
    }
    if (current?.startedAt) {
      status.startedAt = current.startedAt;
    }
    if (lastTerminated) {
      status.lastTerminationReason = lastTerminated.reason;
      status.lastTerminationExitCode = lastTerminated.exitCode;
      status.lastTerminatedAt = lastTerminated.finishedAt;
    }

    return status;
  });
}

/**
 * Parse a raw OTLP log body into a Pod object.
 * The body format: { kvlistValue: { values: [{ key: "type", value: ... }, { key: "object", value: { kvlistValue: ... } }] } }
 */
export function parsePodObject(
  objectKvList: JSONObject,
): KubernetesPodObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }
    const metadata: KubernetesObjectMetadata = parseMetadata(metadataKv);

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );

    // Parse containers
    const containers: Array<KubernetesContainerSpec> = [];
    const initContainers: Array<KubernetesContainerSpec> = [];

    if (specKv && typeof specKv !== "string") {
      const containersArray: string | JSONObject | null = getKvValue(
        specKv,
        "containers",
      );
      if (containersArray && typeof containersArray !== "string") {
        const containerItems: Array<JSONObject> =
          getArrayValues(containersArray);
        for (const cKv of containerItems) {
          containers.push(parseContainerSpec(cKv));
        }
      }

      const initContainersArray: string | JSONObject | null = getKvValue(
        specKv,
        "initContainers",
      );
      if (initContainersArray && typeof initContainersArray !== "string") {
        const initItems: Array<JSONObject> =
          getArrayValues(initContainersArray);
        for (const cKv of initItems) {
          initContainers.push(parseContainerSpec(cKv));
        }
      }
    }

    // Parse volumes
    const volumes: Array<{ name: string; type: string; source: string }> = [];
    if (specKv && typeof specKv !== "string") {
      const volumesArray: string | JSONObject | null = getKvValue(
        specKv,
        "volumes",
      );
      if (volumesArray && typeof volumesArray !== "string") {
        const volItems: Array<JSONObject> = getArrayValues(volumesArray);
        for (const volKv of volItems) {
          const name: string = getKvStringValue(volKv, "name");
          // Volume type is one of: configMap, secret, emptyDir, hostPath, persistentVolumeClaim, etc.
          const volValues: Array<JSONObject> | undefined = volKv["values"] as
            | Array<JSONObject>
            | undefined;
          let volType: string = "unknown";
          let volSource: string = "";
          if (volValues) {
            for (const v of volValues) {
              const k: string = (v["key"] as string) || "";
              if (k !== "name") {
                volType = k;
                const innerVal: JSONObject | undefined = v["value"] as
                  | JSONObject
                  | undefined;
                if (innerVal && innerVal["kvlistValue"]) {
                  const innerKv: JSONObject = innerVal[
                    "kvlistValue"
                  ] as JSONObject;
                  volSource =
                    getKvStringValue(innerKv, "name") ||
                    getKvStringValue(innerKv, "path") ||
                    getKvStringValue(innerKv, "claimName") ||
                    volType;
                }
                break;
              }
            }
          }
          volumes.push({ name, type: volType, source: volSource });
        }
      }
    }

    // Parse tolerations
    const tolerations: Array<{
      key: string;
      operator: string;
      value: string;
      effect: string;
    }> = [];
    if (specKv && typeof specKv !== "string") {
      const tolArray: string | JSONObject | null = getKvValue(
        specKv,
        "tolerations",
      );
      if (tolArray && typeof tolArray !== "string") {
        const tolItems: Array<JSONObject> = getArrayValues(tolArray);
        for (const tolKv of tolItems) {
          tolerations.push({
            key: getKvStringValue(tolKv, "key"),
            operator: getKvStringValue(tolKv, "operator"),
            value: getKvStringValue(tolKv, "value"),
            effect: getKvStringValue(tolKv, "effect"),
          });
        }
      }
    }

    // Parse nodeSelector
    let nodeSelector: Record<string, string> = {};
    if (specKv && typeof specKv !== "string") {
      const nsKv: string | JSONObject | null = getKvValue(
        specKv,
        "nodeSelector",
      );
      if (nsKv && typeof nsKv !== "string") {
        nodeSelector = getKvListAsRecord(nsKv);
      }
    }

    // Parse status
    let phase: string = "";
    let podIP: string = "";
    let hostIP: string = "";
    let qosClass: string = "";
    let podReason: string = "";
    let podMessage: string = "";
    let startTime: string = "";
    let conditions: Array<KubernetesCondition> = [];
    let containerStatuses: Array<KubernetesContainerStatus> = [];
    let initContainerStatuses: Array<KubernetesContainerStatus> = [];

    if (statusKv && typeof statusKv !== "string") {
      phase = getKvStringValue(statusKv, "phase");
      podIP = getKvStringValue(statusKv, "podIP");
      hostIP = getKvStringValue(statusKv, "hostIP");
      qosClass = getKvStringValue(statusKv, "qosClass");
      podReason = getKvStringValue(statusKv, "reason");
      podMessage = shortenKubernetesMessage(
        getKvStringValue(statusKv, "message"),
      );
      startTime = getKvStringValue(statusKv, "startTime");

      const condArray: string | JSONObject | null = getKvValue(
        statusKv,
        "conditions",
      );
      conditions = parseConditions(condArray as JSONObject | null);

      const csArray: string | JSONObject | null = getKvValue(
        statusKv,
        "containerStatuses",
      );
      containerStatuses = parseContainerStatuses(csArray as JSONObject | null);

      const icsArray: string | JSONObject | null = getKvValue(
        statusKv,
        "initContainerStatuses",
      );
      initContainerStatuses = parseContainerStatuses(
        icsArray as JSONObject | null,
      );
    }

    const podStatus: KubernetesPodObject["status"] = {
      phase,
      podIP,
      hostIP,
      qosClass,
      conditions,
      containerStatuses,
      initContainerStatuses,
    };

    // Only when Kubernetes said them, so a stored pod keeps its old shape.
    if (podReason) {
      podStatus.reason = podReason;
    }
    if (podMessage) {
      podStatus.message = podMessage;
    }
    if (startTime) {
      podStatus.startTime = startTime;
    }

    // A kube-bench pod's results (#9873); every other pod keeps its old shape.
    const nodeBenchmark: KubernetesNodeBenchmarkBlock | null =
      isNodeBenchmarkPod(metadata.labels) &&
      statusKv &&
      typeof statusKv !== "string"
        ? readPodNodeBenchmark(statusKv)
        : null;

    return {
      metadata,
      spec: {
        containers,
        initContainers,
        serviceAccountName: specKv
          ? getKvStringValue(specKv as JSONObject, "serviceAccountName")
          : "",
        nodeName: specKv
          ? getKvStringValue(specKv as JSONObject, "nodeName")
          : "",
        nodeSelector,
        tolerations,
        volumes,
        // Only from a spec the agent sent: none is not evaluated, not "sets nothing".
        security:
          specKv && typeof specKv !== "string"
            ? readPodSecurity(kvListToPlainObject(specKv), metadata.annotations)
            : undefined,
        ...(nodeBenchmark ? { nodeBenchmark } : {}),
      },
      status: podStatus,
    };
  } catch {
    return null;
  }
}

export function parseNodeObject(
  objectKvList: JSONObject,
): KubernetesNodeObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );
    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");

    let conditions: Array<KubernetesCondition> = [];
    let nodeInfo: KubernetesNodeObject["status"]["nodeInfo"] = {
      osImage: "",
      kernelVersion: "",
      containerRuntimeVersion: "",
      kubeletVersion: "",
      architecture: "",
      operatingSystem: "",
    };
    let allocatable: Record<string, string> = {};
    let capacity: Record<string, string> = {};
    let addresses: Array<{ type: string; address: string }> = [];

    if (statusKv && typeof statusKv !== "string") {
      const condArray: string | JSONObject | null = getKvValue(
        statusKv,
        "conditions",
      );
      conditions = parseConditions(condArray as JSONObject | null);

      const nodeInfoKv: string | JSONObject | null = getKvValue(
        statusKv,
        "nodeInfo",
      );
      if (nodeInfoKv && typeof nodeInfoKv !== "string") {
        nodeInfo = {
          osImage: getKvStringValue(nodeInfoKv, "osImage"),
          kernelVersion: getKvStringValue(nodeInfoKv, "kernelVersion"),
          containerRuntimeVersion: getKvStringValue(
            nodeInfoKv,
            "containerRuntimeVersion",
          ),
          kubeletVersion: getKvStringValue(nodeInfoKv, "kubeletVersion"),
          architecture: getKvStringValue(nodeInfoKv, "architecture"),
          operatingSystem: getKvStringValue(nodeInfoKv, "operatingSystem"),
        };
      }

      const allocKv: string | JSONObject | null = getKvValue(
        statusKv,
        "allocatable",
      );
      if (allocKv && typeof allocKv !== "string") {
        allocatable = getKvListAsRecord(allocKv);
      }

      const capKv: string | JSONObject | null = getKvValue(
        statusKv,
        "capacity",
      );
      if (capKv && typeof capKv !== "string") {
        capacity = getKvListAsRecord(capKv);
      }

      const addrArray: string | JSONObject | null = getKvValue(
        statusKv,
        "addresses",
      );
      if (addrArray && typeof addrArray !== "string") {
        const addrItems: Array<JSONObject> = getArrayValues(addrArray);
        addresses = addrItems.map((a: JSONObject) => {
          return {
            type: getKvStringValue(a, "type"),
            address: getKvStringValue(a, "address"),
          };
        });
      }
    }

    const node: KubernetesNodeObject = {
      metadata: parseMetadata(metadataKv),
      status: {
        conditions,
        nodeInfo,
        allocatable,
        capacity,
        addresses,
      },
    };

    if (specKv && typeof specKv !== "string") {
      const taintsArray: string | JSONObject | null = getKvValue(
        specKv,
        "taints",
      );
      const providerID: string = getKvStringValue(specKv, "providerID");
      node.spec = {
        unschedulable: getKvStringValue(specKv, "unschedulable") === "true",
        taints:
          taintsArray && typeof taintsArray !== "string"
            ? getArrayValues(taintsArray).map(
                (taint: JSONObject): KubernetesNodeTaint => {
                  return {
                    key: getKvStringValue(taint, "key"),
                    value: getKvStringValue(taint, "value"),
                    effect: getKvStringValue(taint, "effect"),
                  };
                },
              )
            : [],
        ...(providerID ? { providerID } : {}),
      };
    }

    return node;
  } catch {
    return null;
  }
}

export function parseDeploymentObject(
  objectKvList: JSONObject,
): KubernetesDeploymentObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );

    let replicas: number = 0;
    let strategy: string = "";
    let selector: Record<string, string> = {};
    let paused: boolean = false;
    if (specKv && typeof specKv !== "string") {
      replicas = parseInt(getKvStringValue(specKv, "replicas")) || 0;
      paused = getKvStringValue(specKv, "paused") === "true";
      const strategyKv: string | JSONObject | null = getKvValue(
        specKv,
        "strategy",
      );
      if (strategyKv && typeof strategyKv !== "string") {
        strategy = getKvStringValue(strategyKv, "type");
      }
      const selectorKv: string | JSONObject | null = getKvValue(
        specKv,
        "selector",
      );
      if (selectorKv && typeof selectorKv !== "string") {
        const matchLabelsKv: string | JSONObject | null = getKvValue(
          selectorKv,
          "matchLabels",
        );
        if (matchLabelsKv && typeof matchLabelsKv !== "string") {
          selector = getKvListAsRecord(matchLabelsKv);
        }
      }
    }

    let statusReplicas: number = 0;
    let readyReplicas: number = 0;
    let availableReplicas: number = 0;
    let unavailableReplicas: number = 0;
    let updatedReplicas: number = 0;
    let conditions: Array<KubernetesCondition> = [];
    if (statusKv && typeof statusKv !== "string") {
      statusReplicas = parseInt(getKvStringValue(statusKv, "replicas")) || 0;
      readyReplicas =
        parseInt(getKvStringValue(statusKv, "readyReplicas")) || 0;
      availableReplicas =
        parseInt(getKvStringValue(statusKv, "availableReplicas")) || 0;
      unavailableReplicas =
        parseInt(getKvStringValue(statusKv, "unavailableReplicas")) || 0;
      updatedReplicas =
        parseInt(getKvStringValue(statusKv, "updatedReplicas")) || 0;
      const condArray: string | JSONObject | null = getKvValue(
        statusKv,
        "conditions",
      );
      conditions = parseConditions(condArray as JSONObject | null);
    }

    return {
      metadata: parseMetadata(metadataKv),
      spec: {
        replicas,
        strategy,
        selector,
        paused,
        ...withTemplateSecurity(readPodTemplateSecurity(specKv)),
      },
      status: {
        replicas: statusReplicas,
        readyReplicas,
        availableReplicas,
        unavailableReplicas,
        conditions,
        updatedReplicas,
      },
    };
  } catch {
    return null;
  }
}

export function parseStatefulSetObject(
  objectKvList: JSONObject,
): KubernetesStatefulSetObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );

    let replicas: number = 0;
    let serviceName: string = "";
    let podManagementPolicy: string = "";
    let updateStrategy: string = "";
    if (specKv && typeof specKv !== "string") {
      replicas = parseInt(getKvStringValue(specKv, "replicas")) || 0;
      serviceName = getKvStringValue(specKv, "serviceName");
      podManagementPolicy = getKvStringValue(specKv, "podManagementPolicy");
      const usKv: string | JSONObject | null = getKvValue(
        specKv,
        "updateStrategy",
      );
      if (usKv && typeof usKv !== "string") {
        updateStrategy = getKvStringValue(usKv, "type");
      }
    }

    const readStatusNumber: (key: string) => number = (key: string): number => {
      return statusKv
        ? parseInt(getKvStringValue(statusKv as JSONObject, key)) || 0
        : 0;
    };
    const readStatusString: (key: string) => string = (key: string): string => {
      return statusKv ? getKvStringValue(statusKv as JSONObject, key) : "";
    };

    return {
      metadata: parseMetadata(metadataKv),
      spec: {
        replicas,
        serviceName,
        podManagementPolicy,
        updateStrategy,
        ...withTemplateSecurity(readPodTemplateSecurity(specKv)),
      },
      status: {
        replicas: readStatusNumber("replicas"),
        readyReplicas: readStatusNumber("readyReplicas"),
        currentReplicas: readStatusNumber("currentReplicas"),
        updatedReplicas: readStatusNumber("updatedReplicas"),
        availableReplicas: readStatusNumber("availableReplicas"),
        currentRevision: readStatusString("currentRevision"),
        updateRevision: readStatusString("updateRevision"),
      },
    };
  } catch {
    return null;
  }
}

export function parseDaemonSetObject(
  objectKvList: JSONObject,
): KubernetesDaemonSetObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );

    let updateStrategy: string = "";
    if (specKv && typeof specKv !== "string") {
      const usKv: string | JSONObject | null = getKvValue(
        specKv,
        "updateStrategy",
      );
      if (usKv && typeof usKv !== "string") {
        updateStrategy = getKvStringValue(usKv, "type");
      }
    }

    return {
      metadata: parseMetadata(metadataKv),
      spec: {
        updateStrategy,
        ...withTemplateSecurity(readPodTemplateSecurity(specKv)),
      },
      status: {
        desiredNumberScheduled: statusKv
          ? parseInt(
              getKvStringValue(
                statusKv as JSONObject,
                "desiredNumberScheduled",
              ),
            ) || 0
          : 0,
        currentNumberScheduled: statusKv
          ? parseInt(
              getKvStringValue(
                statusKv as JSONObject,
                "currentNumberScheduled",
              ),
            ) || 0
          : 0,
        numberReady: statusKv
          ? parseInt(getKvStringValue(statusKv as JSONObject, "numberReady")) ||
            0
          : 0,
        numberMisscheduled: statusKv
          ? parseInt(
              getKvStringValue(statusKv as JSONObject, "numberMisscheduled"),
            ) || 0
          : 0,
        numberAvailable: statusKv
          ? parseInt(
              getKvStringValue(statusKv as JSONObject, "numberAvailable"),
            ) || 0
          : 0,
        updatedNumberScheduled: statusKv
          ? parseInt(
              getKvStringValue(
                statusKv as JSONObject,
                "updatedNumberScheduled",
              ),
            ) || 0
          : 0,
        numberUnavailable: statusKv
          ? parseInt(
              getKvStringValue(statusKv as JSONObject, "numberUnavailable"),
            ) || 0
          : 0,
      },
    };
  } catch {
    return null;
  }
}

export function parseReplicaSetObject(
  objectKvList: JSONObject,
): KubernetesReplicaSetObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );
    const readNumber: (
      kv: string | JSONObject | null,
      key: string,
    ) => number = (kv: string | JSONObject | null, key: string): number => {
      return kv && typeof kv !== "string"
        ? parseInt(getKvStringValue(kv, key)) || 0
        : 0;
    };

    let selector: Record<string, string> = {};
    if (specKv && typeof specKv !== "string") {
      const selectorKv: string | JSONObject | null = getKvValue(
        specKv,
        "selector",
      );
      const matchLabelsKv: string | JSONObject | null =
        selectorKv && typeof selectorKv !== "string"
          ? getKvValue(selectorKv, "matchLabels")
          : null;
      if (matchLabelsKv && typeof matchLabelsKv !== "string") {
        selector = getKvListAsRecord(matchLabelsKv);
      }
    }

    return {
      metadata: parseMetadata(metadataKv),
      spec: {
        replicas: readNumber(specKv, "replicas"),
        selector,
        ...withTemplateSecurity(readPodTemplateSecurity(specKv)),
      },
      status: {
        replicas: readNumber(statusKv, "replicas"),
        readyReplicas: readNumber(statusKv, "readyReplicas"),
        availableReplicas: readNumber(statusKv, "availableReplicas"),
      },
    };
  } catch {
    return null;
  }
}

export function parseJobObject(
  objectKvList: JSONObject,
): KubernetesJobObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );

    return {
      metadata: parseMetadata(metadataKv),
      spec: {
        completions: specKv
          ? parseInt(getKvStringValue(specKv as JSONObject, "completions")) || 0
          : 0,
        parallelism: specKv
          ? parseInt(getKvStringValue(specKv as JSONObject, "parallelism")) || 0
          : 0,
        backoffLimit: specKv
          ? parseInt(getKvStringValue(specKv as JSONObject, "backoffLimit")) ||
            0
          : 0,
        ...withTemplateSecurity(readPodTemplateSecurity(specKv)),
      },
      status: {
        active: statusKv
          ? parseInt(getKvStringValue(statusKv as JSONObject, "active")) || 0
          : 0,
        succeeded: statusKv
          ? parseInt(getKvStringValue(statusKv as JSONObject, "succeeded")) || 0
          : 0,
        failed: statusKv
          ? parseInt(getKvStringValue(statusKv as JSONObject, "failed")) || 0
          : 0,
        startTime: statusKv
          ? getKvStringValue(statusKv as JSONObject, "startTime")
          : "",
        completionTime: statusKv
          ? getKvStringValue(statusKv as JSONObject, "completionTime")
          : "",
        conditions: statusKv
          ? parseConditions(
              getKvValue(
                statusKv as JSONObject,
                "conditions",
              ) as JSONObject | null,
            )
          : [],
      },
    };
  } catch {
    return null;
  }
}

export function parseCronJobObject(
  objectKvList: JSONObject,
): KubernetesCronJobObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );

    return {
      metadata: parseMetadata(metadataKv),
      spec: {
        schedule: specKv
          ? getKvStringValue(specKv as JSONObject, "schedule")
          : "",
        suspend: specKv
          ? getKvStringValue(specKv as JSONObject, "suspend") === "true"
          : false,
        concurrencyPolicy: specKv
          ? getKvStringValue(specKv as JSONObject, "concurrencyPolicy")
          : "",
        successfulJobsHistoryLimit: specKv
          ? parseInt(
              getKvStringValue(
                specKv as JSONObject,
                "successfulJobsHistoryLimit",
              ),
            ) || 0
          : 0,
        failedJobsHistoryLimit: specKv
          ? parseInt(
              getKvStringValue(specKv as JSONObject, "failedJobsHistoryLimit"),
            ) || 0
          : 0,
        ...withTemplateSecurity(
          readPodTemplateSecurity(specKv, CRON_JOB_POD_TEMPLATE_PATH),
        ),
      },
      status: {
        lastScheduleTime: statusKv
          ? getKvStringValue(statusKv as JSONObject, "lastScheduleTime")
          : "",
        /*
         * status.active is the list of the Jobs it runs now (object
         * references), not a number: count them.
         */
        activeCount: statusKv
          ? countArrayValues(getKvValue(statusKv as JSONObject, "active")) ||
            parseInt(getKvStringValue(statusKv as JSONObject, "active")) ||
            0
          : 0,
        lastSuccessfulTime: statusKv
          ? getKvStringValue(statusKv as JSONObject, "lastSuccessfulTime")
          : "",
      },
    };
  } catch {
    return null;
  }
}

export function parseNamespaceObject(
  objectKvList: JSONObject,
): KubernetesNamespaceObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );

    // The controller's own first, then an operator's, each once.
    const finalizers: Array<string> = Array.from(
      new Set<string>([
        ...getKvStringList(
          specKv && typeof specKv !== "string" ? specKv : undefined,
          "finalizers",
        ),
        ...getKvStringList(metadataKv, "finalizers"),
      ]),
    );

    return {
      metadata: parseMetadata(metadataKv),
      spec: {
        finalizers: finalizers,
      },
      status: {
        phase: statusKv
          ? getKvStringValue(statusKv as JSONObject, "phase")
          : "",
        conditions:
          statusKv && typeof statusKv !== "string"
            ? parseConditions(
                getKvValue(statusKv, "conditions") as JSONObject | null,
              )
            : [],
      },
    };
  } catch {
    return null;
  }
}

export function parsePVCObject(
  objectKvList: JSONObject,
): KubernetesPVCObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const metadata: KubernetesObjectMetadata = parseMetadata(metadataKv);
    if (!metadata.name) {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );

    // Parse spec
    const accessModes: Array<string> = [];
    let storageClassName: string = "";
    let volumeName: string = "";
    let volumeMode: string = "";
    let requestsStorage: string = "";

    if (specKv && typeof specKv !== "string") {
      storageClassName = getKvStringValue(specKv, "storageClassName");
      volumeName = getKvStringValue(specKv, "volumeName");
      volumeMode = getKvStringValue(specKv, "volumeMode");

      const accessModesArray: string | JSONObject | null = getKvValue(
        specKv,
        "accessModes",
      );
      if (accessModesArray && typeof accessModesArray !== "string") {
        const modeValues: Array<JSONObject> =
          (accessModesArray["values"] as Array<JSONObject>) || [];
        for (const v of modeValues) {
          if (v["stringValue"]) {
            accessModes.push(v["stringValue"] as string);
          }
        }
      }

      const resourcesKv: string | JSONObject | null = getKvValue(
        specKv,
        "resources",
      );
      if (resourcesKv && typeof resourcesKv !== "string") {
        requestsStorage = getNestedKvValue(resourcesKv, "requests", "storage");
      }
    }

    // Parse status
    let phase: string = "";
    let capacityStorage: string = "";

    if (statusKv && typeof statusKv !== "string") {
      phase = getKvStringValue(statusKv, "phase");
      capacityStorage = getNestedKvValue(statusKv, "capacity", "storage");
    }

    return {
      metadata,
      spec: {
        accessModes,
        storageClassName,
        volumeName,
        ...(volumeMode ? { volumeMode } : {}),
        resources: {
          requests: {
            storage: requestsStorage,
          },
        },
      },
      status: {
        phase,
        capacity: {
          storage: capacityStorage,
        },
      },
    };
  } catch {
    return null;
  }
}

export function parsePVObject(
  objectKvList: JSONObject,
): KubernetesPVObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const metadata: KubernetesObjectMetadata = parseMetadata(metadataKv);
    if (!metadata.name) {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );

    // Parse spec
    let capacityStorage: string = "";
    const accessModes: Array<string> = [];
    let storageClassName: string = "";
    let persistentVolumeReclaimPolicy: string = "";
    let claimRefName: string = "";
    let claimRefNamespace: string = "";

    if (specKv && typeof specKv !== "string") {
      capacityStorage = getNestedKvValue(specKv, "capacity", "storage");
      storageClassName = getKvStringValue(specKv, "storageClassName");
      persistentVolumeReclaimPolicy = getKvStringValue(
        specKv,
        "persistentVolumeReclaimPolicy",
      );

      const accessModesArray: string | JSONObject | null = getKvValue(
        specKv,
        "accessModes",
      );
      if (accessModesArray && typeof accessModesArray !== "string") {
        const modeValues: Array<JSONObject> =
          (accessModesArray["values"] as Array<JSONObject>) || [];
        for (const v of modeValues) {
          if (v["stringValue"]) {
            accessModes.push(v["stringValue"] as string);
          }
        }
      }

      const claimRefKv: string | JSONObject | null = getKvValue(
        specKv,
        "claimRef",
      );
      if (claimRefKv && typeof claimRefKv !== "string") {
        claimRefName = getKvStringValue(claimRefKv, "name");
        claimRefNamespace = getKvStringValue(claimRefKv, "namespace");
      }
    }

    // Parse status
    let phase: string = "";
    if (statusKv && typeof statusKv !== "string") {
      phase = getKvStringValue(statusKv, "phase");
    }

    return {
      metadata,
      spec: {
        capacity: {
          storage: capacityStorage,
        },
        accessModes,
        storageClassName,
        persistentVolumeReclaimPolicy,
        claimRef: {
          name: claimRefName,
          namespace: claimRefNamespace,
        },
      },
      status: {
        phase,
      },
    };
  } catch {
    return null;
  }
}

export function parseHPAObject(
  objectKvList: JSONObject,
): KubernetesHPAObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );

    let minReplicas: number = 0;
    let maxReplicas: number = 0;
    let scaleTargetRef: { kind: string; name: string } = {
      kind: "",
      name: "",
    };
    const metrics: Array<KubernetesHPAMetricSpec> = [];
    if (specKv && typeof specKv !== "string") {
      minReplicas = parseInt(getKvStringValue(specKv, "minReplicas")) || 0;
      maxReplicas = parseInt(getKvStringValue(specKv, "maxReplicas")) || 0;
      const targetRefKv: string | JSONObject | null = getKvValue(
        specKv,
        "scaleTargetRef",
      );
      if (targetRefKv && typeof targetRefKv !== "string") {
        scaleTargetRef = {
          kind: getKvStringValue(targetRefKv, "kind"),
          name: getKvStringValue(targetRefKv, "name"),
        };
      }
      const metricsArrayKv: string | JSONObject | null = getKvValue(
        specKv,
        "metrics",
      );
      if (metricsArrayKv && typeof metricsArrayKv !== "string") {
        const metricsItems: Array<JSONObject> = getArrayValues(metricsArrayKv);
        for (const metricKv of metricsItems) {
          const metricType: string = getKvStringValue(metricKv, "type");
          let resourceName: string = "";
          let targetType: string = "";
          let targetValue: string = "";
          const resourceKv: string | JSONObject | null = getKvValue(
            metricKv,
            "resource",
          );
          if (resourceKv && typeof resourceKv !== "string") {
            resourceName = getKvStringValue(resourceKv, "name");
            const targetKv: string | JSONObject | null = getKvValue(
              resourceKv,
              "target",
            );
            if (targetKv && typeof targetKv !== "string") {
              targetType = getKvStringValue(targetKv, "type");
              targetValue =
                getKvStringValue(targetKv, "averageUtilization") ||
                getKvStringValue(targetKv, "averageValue") ||
                getKvStringValue(targetKv, "value");
            }
          }
          metrics.push({
            type: metricType,
            resourceName,
            targetType,
            targetValue,
          });
        }
      }
    }

    let currentReplicas: number = 0;
    let desiredReplicas: number = 0;
    let conditions: Array<KubernetesHPACondition> = [];
    if (statusKv && typeof statusKv !== "string") {
      currentReplicas =
        parseInt(getKvStringValue(statusKv, "currentReplicas")) || 0;
      desiredReplicas =
        parseInt(getKvStringValue(statusKv, "desiredReplicas")) || 0;
      const condArray: string | JSONObject | null = getKvValue(
        statusKv,
        "conditions",
      );
      if (condArray && typeof condArray !== "string") {
        const condItems: Array<JSONObject> = getArrayValues(condArray);
        conditions = condItems.map(
          (condKv: JSONObject): KubernetesHPACondition => {
            return {
              type: getKvStringValue(condKv, "type"),
              status: getKvStringValue(condKv, "status"),
              reason: getKvStringValue(condKv, "reason"),
              message: getKvStringValue(condKv, "message"),
              lastTransitionTime: getKvStringValue(
                condKv,
                "lastTransitionTime",
              ),
            };
          },
        );
      }
    }

    return {
      metadata: parseMetadata(metadataKv),
      spec: { minReplicas, maxReplicas, scaleTargetRef, metrics },
      status: { currentReplicas, desiredReplicas, conditions },
    };
  } catch {
    return null;
  }
}

/*
 * A core Service. The kubernetes-agent chart's openshift preset pulls these
 * with the Routes that send traffic to them.
 */
export function parseServiceObject(
  objectKvList: JSONObject,
): KubernetesServiceObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );
    const spec: JSONObject | undefined =
      specKv && typeof specKv !== "string" ? specKv : undefined;

    const selectorKv: string | JSONObject | null = getKvValue(spec, "selector");
    const portsKv: string | JSONObject | null = getKvValue(spec, "ports");
    const ports: Array<KubernetesServicePort> =
      portsKv && typeof portsKv !== "string"
        ? getArrayValues(portsKv).map(
            (portKv: JSONObject): KubernetesServicePort => {
              return {
                name: getKvStringValue(portKv, "name"),
                protocol: getKvStringValue(portKv, "protocol"),
                port: parseInt(getKvStringValue(portKv, "port")) || 0,
                targetPort: getKvStringValue(portKv, "targetPort"),
                nodePort: parseInt(getKvStringValue(portKv, "nodePort")) || 0,
              };
            },
          )
        : [];

    const loadBalancerKv: string | JSONObject | null =
      statusKv && typeof statusKv !== "string"
        ? getKvValue(statusKv, "loadBalancer")
        : null;
    const ingressKv: string | JSONObject | null =
      loadBalancerKv && typeof loadBalancerKv !== "string"
        ? getKvValue(loadBalancerKv, "ingress")
        : null;
    const loadBalancerIngress: Array<string> =
      ingressKv && typeof ingressKv !== "string"
        ? getArrayValues(ingressKv)
            .map((addressKv: JSONObject): string => {
              return (
                getKvStringValue(addressKv, "hostname") ||
                getKvStringValue(addressKv, "ip")
              );
            })
            .filter((address: string): boolean => {
              return address.length > 0;
            })
        : [];

    return {
      metadata: parseMetadata(metadataKv),
      spec: {
        type: getKvStringValue(spec, "type"),
        clusterIP: getKvStringValue(spec, "clusterIP"),
        externalName: getKvStringValue(spec, "externalName"),
        sessionAffinity: getKvStringValue(spec, "sessionAffinity"),
        selector:
          selectorKv && typeof selectorKv !== "string"
            ? getKvListAsRecord(selectorKv)
            : {},
        ports: ports,
      },
      status: { loadBalancerIngress: loadBalancerIngress },
    };
  } catch {
    return null;
  }
}

export function parseVPAObject(
  objectKvList: JSONObject,
): KubernetesVPAObject | null {
  try {
    const metadataKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "metadata",
    );
    if (!metadataKv || typeof metadataKv === "string") {
      return null;
    }

    const specKv: string | JSONObject | null = getKvValue(objectKvList, "spec");
    const statusKv: string | JSONObject | null = getKvValue(
      objectKvList,
      "status",
    );

    let targetRef: { kind: string; name: string } = { kind: "", name: "" };
    let updatePolicy: { updateMode: string } = { updateMode: "" };
    let resourcePolicy: string = "";
    if (specKv && typeof specKv !== "string") {
      const targetRefKv: string | JSONObject | null = getKvValue(
        specKv,
        "targetRef",
      );
      if (targetRefKv && typeof targetRefKv !== "string") {
        targetRef = {
          kind: getKvStringValue(targetRefKv, "kind"),
          name: getKvStringValue(targetRefKv, "name"),
        };
      }
      const updatePolicyKv: string | JSONObject | null = getKvValue(
        specKv,
        "updatePolicy",
      );
      if (updatePolicyKv && typeof updatePolicyKv !== "string") {
        updatePolicy = {
          updateMode: getKvStringValue(updatePolicyKv, "updateMode"),
        };
      }
      resourcePolicy = getKvStringValue(specKv, "resourcePolicy");
    }

    const containerRecommendations: Array<KubernetesVPAContainerRecommendation> =
      [];
    if (statusKv && typeof statusKv !== "string") {
      const recommendationKv: string | JSONObject | null = getKvValue(
        statusKv,
        "recommendation",
      );
      if (recommendationKv && typeof recommendationKv !== "string") {
        const containerRecsArrayKv: string | JSONObject | null = getKvValue(
          recommendationKv,
          "containerRecommendations",
        );
        if (containerRecsArrayKv && typeof containerRecsArrayKv !== "string") {
          const recItems: Array<JSONObject> =
            getArrayValues(containerRecsArrayKv);
          for (const recKv of recItems) {
            const targetKv: string | JSONObject | null = getKvValue(
              recKv,
              "target",
            );
            const lowerBoundKv: string | JSONObject | null = getKvValue(
              recKv,
              "lowerBound",
            );
            const upperBoundKv: string | JSONObject | null = getKvValue(
              recKv,
              "upperBound",
            );
            containerRecommendations.push({
              containerName: getKvStringValue(recKv, "containerName"),
              target:
                targetKv && typeof targetKv !== "string"
                  ? getKvListAsRecord(targetKv)
                  : {},
              lowerBound:
                lowerBoundKv && typeof lowerBoundKv !== "string"
                  ? getKvListAsRecord(lowerBoundKv)
                  : {},
              upperBound:
                upperBoundKv && typeof upperBoundKv !== "string"
                  ? getKvListAsRecord(upperBoundKv)
                  : {},
            });
          }
        }
      }
    }

    return {
      metadata: parseMetadata(metadataKv),
      spec: { targetRef, updatePolicy, resourcePolicy },
      status: {
        recommendation: { containerRecommendations },
      },
    };
  } catch {
    return null;
  }
}

/*
 * The watch event a k8sobjects record in watch mode carries: the object was
 * created, changed or deleted.
 */
export enum KubernetesWatchEventType {
  Added = "ADDED",
  Modified = "MODIFIED",
  Deleted = "DELETED",
}

/*
 * A k8sobjects record: the object, and the watch event that sent it. In
 * watch mode the receiver's body is {type: ADDED | MODIFIED | DELETED,
 * object}; in pull mode it is the object alone, sent by no event
 * (watchEventType null).
 */
export interface KubernetesObjectLogRecord {
  object: JSONObject;
  watchEventType: string | null;
}

/**
 * Extract the K8s object from a raw OTLP log body string.
 * For k8sobjects pull mode, the body is:
 * { kvlistValue: { values: [{ key: "type", value: ... }, { key: "object", value: { kvlistValue: ... } }] } }
 * OR for some modes, the object may be at the top level.
 */
export function extractObjectFromLogBody(
  bodyString: string,
): JSONObject | null {
  return extractObjectRecordFromLogBody(bodyString)?.object || null;
}

/*
 * The object of a k8sobjects record, and the watch event that sent it, from
 * the raw OTLP log body string (extractObjectFromLogBody's shapes).
 */
export function extractObjectRecordFromLogBody(
  bodyString: string,
): KubernetesObjectLogRecord | null {
  try {
    const bodyObj: JSONObject = JSON.parse(bodyString) as JSONObject;
    // Handle both camelCase (JSON encoding) and snake_case (protobuf via protobufjs)
    const topKvList: JSONObject | undefined = (bodyObj["kvlistValue"] ||
      bodyObj["kvlist_value"]) as JSONObject | undefined;
    if (!topKvList) {
      return null;
    }

    // Try to get the "object" key (used in watch mode)
    const objectVal: string | JSONObject | null = getKvValue(
      topKvList,
      "object",
    );
    if (objectVal && typeof objectVal !== "string") {
      return {
        object: objectVal,
        watchEventType: getKvStringValue(topKvList, "type") || null,
      };
    }

    /*
     * If no "object" key, the kvlist might BE the object (pull mode)
     * Check if it has typical K8s fields
     */
    const kind: string | JSONObject | null = getKvValue(topKvList, "kind");
    if (kind) {
      return { object: topKvList, watchEventType: null };
    }

    // Also check "metadata" as a fallback for objects without "kind"
    const metadata: string | JSONObject | null = getKvValue(
      topKvList,
      "metadata",
    );
    if (metadata && typeof metadata !== "string") {
      return { object: topKvList, watchEventType: null };
    }

    return null;
  } catch {
    return null;
  }
}
