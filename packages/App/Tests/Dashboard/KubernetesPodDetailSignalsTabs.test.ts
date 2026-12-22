import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "../../FeatureSet/Dashboard/src",
);

function readDashboardSource(relativePath: string): string {
  return fs.readFileSync(path.join(DASHBOARD_SRC, relativePath), "utf8");
}

describe("Kubernetes PodDetail telemetry and incident tabs (#11892)", () => {
  test("PodDetail exposes Traces, Exceptions, and Incidents & Alerts tabs alongside Logs and Metrics", () => {
    const source: string = readDashboardSource(
      "Pages/Kubernetes/View/PodDetail.tsx",
    );

    expect(source).toContain('name: "Traces"');
    expect(source).toContain("<KubernetesPodTracesTab");
    expect(source).toContain('name: "Exceptions"');
    expect(source).toContain("<KubernetesPodExceptionsTab");
    expect(source).toContain('name: "Incidents & Alerts"');
    expect(source).toContain("<KubernetesPodIncidentsAlertsTab");
  });

  test("KubernetesPodTracesTab scopes TracesViewer by pod entityKey and cluster/namespace/pod attributes", () => {
    const source: string = readDashboardSource(
      "Components/Kubernetes/KubernetesPodTracesTab.tsx",
    );

    expect(source).toContain("keyForKubernetesPod");
    expect(source).toContain('"resource.k8s.cluster.name"');
    expect(source).toContain('"resource.k8s.pod.name"');
    expect(source).toContain('"resource.k8s.namespace.name"');
    expect(source).toContain("offersCreateMonitor={true}");
    expect(source).toContain("defaultSpanType={TraceSpanType.All}");
  });

  test("KubernetesPodExceptionsTab scopes ExceptionsViewer by pod entityKey with Kubernetes Pod display", () => {
    const source: string = readDashboardSource(
      "Components/Kubernetes/KubernetesPodExceptionsTab.tsx",
    );

    expect(source).toContain("keyForKubernetesPod");
    expect(source).toContain("entityKeysFilter={podScope.entityKeysFilter}");
    expect(source).toContain("entityKeyDisplays={podScope.entityKeyDisplays}");
    expect(source).toContain('displayKey: "Kubernetes Pod"');
    expect(source).toContain('defaultClassScope="all"');
  });

  test("KubernetesPodIncidentsAlertsTab lists cluster incidents and alerts and carries KubernetesCluster createFrom", () => {
    const source: string = readDashboardSource(
      "Components/Kubernetes/KubernetesPodIncidentsAlertsTab.tsx",
    );

    expect(source).toContain("<IncidentsTable");
    expect(source).toContain("<AlertsTable");
    expect(source).toContain(
      "kubernetesClusters: new Includes([props.clusterId])",
    );
    expect(source).toContain("kind: CreateFromRecordKind.KubernetesCluster");
  });
});
