import { isOpenShiftClusterProvider } from "Common/Types/Kubernetes/KubernetesClusterProvider";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  getKubernetesAgentUpgradeCommand,
  KUBERNETES_AGENT_HELM_NAMESPACE,
} from "./DocumentationMarkdown";

/*
 * What a Kubernetes cluster's Control Plane and Service Mesh tabs say when
 * their charts come back empty: which kubernetes-agent Helm values collect
 * those metrics, the command that sets them, and where the docs explain it.
 *
 * The pages used to open on an always-on blue box with one sentence for all
 * their tabs, so every cluster that already sent the metrics read a setup
 * hint above working charts. It was also wrong in places: it said CoreDNS
 * metrics are available on every cluster (coreDns.enabled is off by
 * default), and it sent Cilium users to serviceMesh.provider, which only
 * accepts istio and linkerd. Each tab now explains itself, in place of its
 * charts, only once they have loaded and found nothing.
 *
 * React-free on purpose: App/Tests/Dashboard/KubernetesMetricsSetupAccuracy
 * holds every value named here to the agent chart's values.yaml and schema,
 * and every link to a heading in the docs.
 */

export enum KubernetesMetricsSource {
  Etcd = "etcd",
  ApiServer = "api-server",
  Scheduler = "scheduler",
  ControllerManager = "controller-manager",
  CoreDns = "coredns",
  KubeProxy = "kube-proxy",
  Cilium = "cilium",
  Istio = "istio",
  // The Istio tab's Pilot (istiod) card: the agent reads the sidecars only.
  Istiod = "istiod",
  Linkerd = "linkerd",
  // The Linkerd tab's control plane card: the agent reads the proxies only.
  LinkerdControlPlane = "linkerd-control-plane",
}

/*
 * The English page, named outright. A docs link without a language is sent
 * to the reader's Accept-Language copy of the page, and the sections these
 * hints link to (CoreDNS, service mesh, what the agent does not collect) are
 * on the English page only; a translated heading also slugs to another
 * anchor. So a German reader would land at the top of a page that does not
 * say what the hint says.
 */
export const KUBERNETES_AGENT_DOCS_ROUTE: string =
  "/docs/en/telemetry/kubernetes-agent";

export const KUBERNETES_CONTROL_PLANE_DOCS_ROUTE: string = `${KUBERNETES_AGENT_DOCS_ROUTE}#enable-control-plane-monitoring`;
export const KUBERNETES_COREDNS_DOCS_ROUTE: string = `${KUBERNETES_AGENT_DOCS_ROUTE}#enable-coredns-metrics`;
export const KUBERNETES_SERVICE_MESH_DOCS_ROUTE: string = `${KUBERNETES_AGENT_DOCS_ROUTE}#enable-service-mesh-metrics`;
export const KUBERNETES_NOT_COLLECTED_DOCS_ROUTE: string = `${KUBERNETES_AGENT_DOCS_ROUTE}#metrics-the-agent-does-not-collect`;

/*
 * Where the API server answers from inside any cluster, with the service
 * account token and the /metrics grant the chart gives the agent. The
 * chart's default for controlPlane.apiServer.endpoints since its old one,
 * localhost:6443, was the agent's own pod (it has no host network); the
 * command still sets it, so a release that kept the old default through
 * --reuse-values moves too.
 */
export const IN_CLUSTER_API_SERVER_METRICS_URL: string =
  "https://kubernetes.default.svc:443/metrics";

// The resource attribute every Kubernetes chart on these pages filters on.
export const KUBERNETES_CLUSTER_NAME_ATTRIBUTE: string = "k8s.cluster.name";

/*
 * The placeholder a description uses for the cluster's own name, which the
 * page fills in.
 */
export const CLUSTER_NAME_PLACEHOLDER: string = "clusterName";

export interface KubernetesMetricsSetup {
  source: KubernetesMetricsSource;
  // The empty state's heading: what is missing.
  title: string;
  /*
   * What collects these metrics, or that the agent does not. A template
   * (the translation key) whose placeholders are drawn as code from `code`,
   * plus {{clusterName}}, which the page fills in.
   */
  description: string;
  // Placeholder -> the Helm value (or other code) it stands for.
  code: Record<string, string>;
  /*
   * The `--set` flags that turn collection on, for a `helm upgrade` of the
   * installed agent. Empty when no agent value collects these metrics.
   */
  helmFlags: Array<string>;
  // Commands that come before that upgrade, when it needs something made first.
  commandsBefore?: Array<string> | undefined;
  // The docs section that explains it.
  docsRoute: string;
}

const CONTROL_PLANE_ENABLED: string = "controlPlane.enabled";
const CONTROL_PLANE_FLAG: string = "--set controlPlane.enabled=true";

const KUBERNETES_METRICS_SETUPS: Record<
  KubernetesMetricsSource,
  KubernetesMetricsSetup
> = {
  [KubernetesMetricsSource.Etcd]: {
    source: KubernetesMetricsSource.Etcd,
    title: translationKey("No etcd metrics from this cluster"),
    /*
     * etcd's two metrics ports: plain HTTP on kubeadm's
     * --listen-metrics-urls (2381), which an http:// endpoint is scraped
     * in, and the HTTPS client port (2379), which asks for the client
     * certificate the Secret in controlPlane.etcd.clientCertSecret holds.
     */
    description: translationKey(
      "Turn on {{enabled}} and point {{endpoints}} at etcd on the control-plane nodes: http:// for its plain metrics port, or its HTTPS client port with {{secret}} naming a Secret that holds the client certificate etcd asks for. Managed clusters such as EKS, GKE and AKS don't expose etcd.",
    ),
    code: {
      enabled: CONTROL_PLANE_ENABLED,
      endpoints: "controlPlane.etcd.endpoints",
      secret: "controlPlane.etcd.clientCertSecret",
    },
    helmFlags: [CONTROL_PLANE_FLAG],
    docsRoute: KUBERNETES_CONTROL_PLANE_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.ApiServer]: {
    source: KubernetesMetricsSource.ApiServer,
    title: translationKey("No API server metrics from this cluster"),
    description: translationKey(
      "Turn on {{enabled}} and point {{endpoints}} at the API server. The command below uses the address it answers on inside the cluster, {{address}}.",
    ),
    code: {
      enabled: CONTROL_PLANE_ENABLED,
      endpoints: "controlPlane.apiServer.endpoints",
      address: IN_CLUSTER_API_SERVER_METRICS_URL,
    },
    helmFlags: [
      CONTROL_PLANE_FLAG,
      `--set "controlPlane.apiServer.endpoints={${IN_CLUSTER_API_SERVER_METRICS_URL}}"`,
    ],
    docsRoute: KUBERNETES_CONTROL_PLANE_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.Scheduler]: {
    source: KubernetesMetricsSource.Scheduler,
    title: translationKey("No scheduler metrics from this cluster"),
    description: translationKey(
      "Turn on {{enabled}} and point {{endpoints}} at a scheduler metrics address the agent's pod can reach. Managed clusters such as EKS, GKE and AKS don't expose the scheduler.",
    ),
    code: {
      enabled: CONTROL_PLANE_ENABLED,
      endpoints: "controlPlane.scheduler.endpoints",
    },
    helmFlags: [CONTROL_PLANE_FLAG],
    docsRoute: KUBERNETES_CONTROL_PLANE_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.ControllerManager]: {
    source: KubernetesMetricsSource.ControllerManager,
    title: translationKey("No controller manager metrics from this cluster"),
    description: translationKey(
      "Turn on {{enabled}} and point {{endpoints}} at a controller manager metrics address the agent's pod can reach. Managed clusters such as EKS, GKE and AKS don't expose the controller manager.",
    ),
    code: {
      enabled: CONTROL_PLANE_ENABLED,
      endpoints: "controlPlane.controllerManager.endpoints",
    },
    helmFlags: [CONTROL_PLANE_FLAG],
    docsRoute: KUBERNETES_CONTROL_PLANE_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.CoreDns]: {
    source: KubernetesMetricsSource.CoreDns,
    title: translationKey("No CoreDNS metrics from this cluster"),
    description: translationKey(
      "Turn on {{enabled}}. If your cluster's CoreDNS is not kube-dns in kube-system on port 9153, also set {{namespace}}, {{service}} and {{port}}. GKE runs kube-dns or Cloud DNS instead of CoreDNS, so this stays empty there.",
    ),
    code: {
      enabled: "coreDns.enabled",
      namespace: "coreDns.namespace",
      service: "coreDns.service",
      port: "coreDns.port",
    },
    helmFlags: ["--set coreDns.enabled=true"],
    docsRoute: KUBERNETES_COREDNS_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.KubeProxy]: {
    source: KubernetesMetricsSource.KubeProxy,
    title: translationKey("No kube-proxy metrics from this cluster"),
    description: translationKey(
      "The kubernetes-agent doesn't collect kube-proxy metrics. They appear here when another collector sends them to OneUptime with {{attribute}} set to {{clusterName}}.",
    ),
    code: {
      attribute: KUBERNETES_CLUSTER_NAME_ATTRIBUTE,
    },
    helmFlags: [],
    docsRoute: KUBERNETES_NOT_COLLECTED_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.Cilium]: {
    source: KubernetesMetricsSource.Cilium,
    title: translationKey("No Cilium metrics from this cluster"),
    description: translationKey(
      "The kubernetes-agent doesn't collect Cilium or Hubble metrics. They appear here when another collector sends them to OneUptime with {{attribute}} set to {{clusterName}}.",
    ),
    code: {
      attribute: KUBERNETES_CLUSTER_NAME_ATTRIBUTE,
    },
    helmFlags: [],
    docsRoute: KUBERNETES_NOT_COLLECTED_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.Istio]: {
    source: KubernetesMetricsSource.Istio,
    title: translationKey("No Istio metrics from this cluster"),
    description: translationKey(
      "Turn on {{enabled}} and set {{provider}} to {{value}}. The agent then reads the metrics of every Istio sidecar.",
    ),
    code: {
      enabled: "serviceMesh.enabled",
      provider: "serviceMesh.provider",
      value: "istio",
    },
    helmFlags: [
      "--set serviceMesh.enabled=true",
      "--set serviceMesh.provider=istio",
    ],
    docsRoute: KUBERNETES_SERVICE_MESH_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.Istiod]: {
    source: KubernetesMetricsSource.Istiod,
    title: translationKey("No istiod metrics from this cluster"),
    description: translationKey(
      "The kubernetes-agent reads the Istio sidecars, not istiod, so it doesn't collect these. They appear here when another collector sends them to OneUptime with {{attribute}} set to {{clusterName}}.",
    ),
    code: {
      attribute: KUBERNETES_CLUSTER_NAME_ATTRIBUTE,
    },
    helmFlags: [],
    docsRoute: KUBERNETES_NOT_COLLECTED_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.Linkerd]: {
    source: KubernetesMetricsSource.Linkerd,
    title: translationKey("No Linkerd metrics from this cluster"),
    description: translationKey(
      "Turn on {{enabled}} and set {{provider}} to {{value}}. The agent then reads the metrics of every Linkerd proxy.",
    ),
    code: {
      enabled: "serviceMesh.enabled",
      provider: "serviceMesh.provider",
      value: "linkerd",
    },
    helmFlags: [
      "--set serviceMesh.enabled=true",
      "--set serviceMesh.provider=linkerd",
    ],
    docsRoute: KUBERNETES_SERVICE_MESH_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.LinkerdControlPlane]: {
    source: KubernetesMetricsSource.LinkerdControlPlane,
    title: translationKey("No Linkerd control plane metrics from this cluster"),
    description: translationKey(
      "The kubernetes-agent reads the Linkerd proxies, not the control plane's own components, so it doesn't collect these. They appear here when another collector sends them to OneUptime with {{attribute}} set to {{clusterName}}.",
    ),
    code: {
      attribute: KUBERNETES_CLUSTER_NAME_ATTRIBUTE,
    },
    helmFlags: [],
    docsRoute: KUBERNETES_NOT_COLLECTED_DOCS_ROUTE,
  },
};

/*
 * The Secret the etcd hint on OpenShift makes. The name is the agent docs',
 * and the chart takes any name.
 */
export const OPENSHIFT_ETCD_CLIENT_CERT_SECRET: string = "etcd-client-cert";

/*
 * The three tabs that read differently on an OpenShift cluster, where sending
 * the reader to list node addresses is wrong. The chart's OpenShift presets
 * find each replica through service discovery, so controlPlane.enabled is all
 * the scheduler and the controller manager need, and etcd needs a client
 * certificate, which OpenShift already has one of. The API server's hint is
 * the same on every cluster, and every other tab with it.
 */
const OPENSHIFT_KUBERNETES_METRICS_SETUPS: Partial<
  Record<KubernetesMetricsSource, KubernetesMetricsSetup>
> = {
  [KubernetesMetricsSource.Etcd]: {
    source: KubernetesMetricsSource.Etcd,
    title: translationKey("No etcd metrics from this cluster"),
    description: translationKey(
      "Turn on {{enabled}} and set {{secret}} to a Secret that holds etcd's client certificate. The commands below copy OpenShift's own into one, which takes cluster-admin rights. A hosted control plane, such as ROSA with HCP, runs etcd outside the cluster, so this stays empty there.",
    ),
    code: {
      enabled: CONTROL_PLANE_ENABLED,
      secret: "controlPlane.etcd.clientCertSecret",
    },
    commandsBefore: [
      "oc extract secret/etcd-metric-client --namespace openshift-etcd-operator --to=etcd-cert --confirm",
      "oc extract configmap/etcd-metric-serving-ca --namespace openshift-etcd-operator --to=etcd-cert --confirm",
      `oc create secret generic ${OPENSHIFT_ETCD_CLIENT_CERT_SECRET} \\
  --namespace ${KUBERNETES_AGENT_HELM_NAMESPACE} \\
  --from-file=ca.crt=etcd-cert/ca-bundle.crt \\
  --from-file=tls.crt=etcd-cert/tls.crt \\
  --from-file=tls.key=etcd-cert/tls.key`,
      "rm -r etcd-cert",
    ],
    helmFlags: [
      CONTROL_PLANE_FLAG,
      `--set controlPlane.etcd.clientCertSecret=${OPENSHIFT_ETCD_CLIENT_CERT_SECRET}`,
    ],
    docsRoute: KUBERNETES_CONTROL_PLANE_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.Scheduler]: {
    source: KubernetesMetricsSource.Scheduler,
    title: translationKey("No scheduler metrics from this cluster"),
    description: translationKey(
      "Turn on {{enabled}}. The agent then finds every scheduler on OpenShift by itself and reads each one. A hosted control plane, such as ROSA with HCP, runs the scheduler outside the cluster, so this stays empty there.",
    ),
    code: {
      enabled: CONTROL_PLANE_ENABLED,
    },
    helmFlags: [CONTROL_PLANE_FLAG],
    docsRoute: KUBERNETES_CONTROL_PLANE_DOCS_ROUTE,
  },
  [KubernetesMetricsSource.ControllerManager]: {
    source: KubernetesMetricsSource.ControllerManager,
    title: translationKey("No controller manager metrics from this cluster"),
    description: translationKey(
      "Turn on {{enabled}}. The agent then finds every controller manager on OpenShift by itself and reads each one. A hosted control plane, such as ROSA with HCP, runs the controller manager outside the cluster, so this stays empty there.",
    ),
    code: {
      enabled: CONTROL_PLANE_ENABLED,
    },
    helmFlags: [CONTROL_PLANE_FLAG],
    docsRoute: KUBERNETES_CONTROL_PLANE_DOCS_ROUTE,
  },
};

/*
 * A tab's hint, for the cluster it is shown on: `clusterProvider` is the
 * cluster's KubernetesCluster.provider.
 */
export function getKubernetesMetricsSetup(
  source: KubernetesMetricsSource,
  clusterProvider?: string | null | undefined,
): KubernetesMetricsSetup {
  const onOpenShift: KubernetesMetricsSetup | undefined =
    isOpenShiftClusterProvider(clusterProvider)
      ? OPENSHIFT_KUBERNETES_METRICS_SETUPS[source]
      : undefined;

  return onOpenShift || KUBERNETES_METRICS_SETUPS[source];
}

// The hints only an OpenShift cluster sees.
export function getOpenShiftKubernetesMetricsSetups(): Array<KubernetesMetricsSetup> {
  return Object.values(OPENSHIFT_KUBERNETES_METRICS_SETUPS);
}

export function getAllKubernetesMetricsSetups(): Array<KubernetesMetricsSetup> {
  return Object.values(KubernetesMetricsSource).map(
    (source: KubernetesMetricsSource): KubernetesMetricsSetup => {
      return getKubernetesMetricsSetup(source);
    },
  );
}

/*
 * The `helm upgrade` of the installed agent that collects these metrics, or
 * null when no agent value does. --reset-then-reuse-values keeps the
 * install's URL, key, cluster name and every other value it was given, and
 * takes the rest from the chart. Whatever it needs made first comes before it.
 */
export function getKubernetesMetricsSetupCommand(
  source: KubernetesMetricsSource,
  clusterProvider?: string | null | undefined,
  serverVersion?: unknown,
): string | null {
  const setup: KubernetesMetricsSetup = getKubernetesMetricsSetup(
    source,
    clusterProvider,
  );

  if (setup.helmFlags.length === 0) {
    return null;
  }

  return [
    ...(setup.commandsBefore || []),
    getKubernetesAgentUpgradeCommand(setup.helmFlags, serverVersion),
  ].join("\n");
}
