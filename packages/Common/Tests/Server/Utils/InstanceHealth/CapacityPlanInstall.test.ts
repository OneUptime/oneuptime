import { describe, expect, test } from "@jest/globals";
import {
  readCapacityPlanInstall,
  readTiersHandedWork,
} from "../../../../Server/Utils/InstanceHealth/CapacityPlanInstall";
import { CapacityPlanInstall } from "../../../../Types/Capacity/CapacityPlan";
import { ScaleProfileName } from "../../../../Types/Capacity/ScaleProfiles";
import Dictionary from "../../../../Types/Dictionary";
import { ServerInstallKind } from "../../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * HOW THE CAPACITY PLAN READS THE INSTALL (#12915): what the Helm chart
 * tells its app pods (templates/_capacity-plan.tpl), and what Docker
 * Compose tells its app (docker-compose.base.yml, docker-compose.scale.yml).
 */

// An app pod of the Helm chart, as templates/app.yaml sets it.
const HELM_POD: Dictionary<string> = {
  KUBERNETES_SERVICE_HOST: "10.0.0.1",
  POD_NAME: "oneuptime-app-6d9f7-x2x4q",
  POD_NAMESPACE: "monitoring",
  HELM_RELEASE_NAME: "oneuptime",
  ONEUPTIME_SCALE: "auto",
  ONEUPTIME_SCALE_PROFILE: "medium",
  ONEUPTIME_HELM_CHART_VERSION: "9.1.0",
  ONEUPTIME_CLICKHOUSE_VOLUME_SETTING: "clickhouse.persistence.size",
  ONEUPTIME_CLICKHOUSE_VOLUME_SIZE: "200Gi",
  ONEUPTIME_CLICKHOUSE_SHARDS: "1",
};

const COMPOSE_APP: Dictionary<string> = {
  INSTALLED_WITH: "docker-compose",
  ONEUPTIME_COMPOSE_FILE:
    "docker-compose.yml:docker-compose.scale.yml:docker-compose.override.yml",
  ONEUPTIME_COMPOSE_PROFILES: "worker,clamav",
  ONEUPTIME_COMPOSE_PATH_SEPARATOR: "",
  ONEUPTIME_COMPOSE_SCALE_OVERLAY: "true",
  DISABLE_QUEUE_WORKERS: "True",
};

describe("on the Helm chart", () => {
  test("reads the scale, the profile that runs, the release and how ClickHouse's volume is sized", () => {
    expect(readCapacityPlanInstall(HELM_POD)).toEqual({
      kind: ServerInstallKind.Kubernetes,
      helm: {
        scale: "auto",
        profile: ScaleProfileName.Medium,
        release: "oneuptime",
        namespace: "monitoring",
        chartVersion: "9.1.0",
        clickhouseVolumeSetting: "clickhouse.persistence.size",
        clickhouseVolumeSize: "200Gi",
        clickhouseShards: 1,
      },
      compose: null,
    });
  });

  test("none is the chart's stock defaults: a profile it knows does not run", () => {
    const install: CapacityPlanInstall = readCapacityPlanInstall({
      ...HELM_POD,
      ONEUPTIME_SCALE: "",
      ONEUPTIME_SCALE_PROFILE: "none",
    });

    expect(install.helm!.profile).toBeNull();
    expect(install.helm!.scale).toBe("");
  });

  test("a chart from before the plan tells nothing", () => {
    const old: Dictionary<string | undefined> = { ...HELM_POD };

    delete old["ONEUPTIME_SCALE_PROFILE"];

    expect(readCapacityPlanInstall(old).helm).toBeNull();
  });

  test("leaves out what is not a Kubernetes name or a chart version: it goes into a command an admin copies", () => {
    const install: CapacityPlanInstall = readCapacityPlanInstall({
      ...HELM_POD,
      HELM_RELEASE_NAME: "oneuptime; rm -rf /",
      POD_NAMESPACE: "Monitoring",
      ONEUPTIME_HELM_CHART_VERSION: "9.1.0 && curl",
      ONEUPTIME_CLICKHOUSE_VOLUME_SETTING:
        "clickhouse.persistence.size --set x=y",
    });

    expect(install.helm!.release).toBeNull();
    expect(install.helm!.namespace).toBeNull();
    expect(install.helm!.chartVersion).toBeNull();
    expect(install.helm!.clickhouseVolumeSetting).toBeNull();
    expect(install.helm!.clickhouseVolumeSize).toBeNull();
  });

  test("a ClickHouse the chart does not run has no volume setting; the Altinity operator's, its own", () => {
    const external: CapacityPlanInstall = readCapacityPlanInstall({
      ...HELM_POD,
      ONEUPTIME_CLICKHOUSE_VOLUME_SETTING: "",
      ONEUPTIME_CLICKHOUSE_VOLUME_SIZE: "",
    });
    const altinity: CapacityPlanInstall = readCapacityPlanInstall({
      ...HELM_POD,
      ONEUPTIME_CLICKHOUSE_VOLUME_SETTING:
        "clickhouseOperator.altinity.persistence.size",
      ONEUPTIME_CLICKHOUSE_SHARDS: "4",
    });

    expect(external.helm!.clickhouseVolumeSetting).toBeNull();
    expect(external.helm!.clickhouseVolumeSize).toBeNull();
    expect(altinity.helm!.clickhouseVolumeSetting).toBe(
      "clickhouseOperator.altinity.persistence.size",
    );
    expect(altinity.helm!.clickhouseShards).toBe(4);
  });

  test("shards it cannot read count as one", () => {
    expect(
      readCapacityPlanInstall({
        ...HELM_POD,
        ONEUPTIME_CLICKHOUSE_SHARDS: "two",
      }).helm!.clickhouseShards,
    ).toBe(1);
  });
});

describe("on Docker Compose", () => {
  test("reads the files and profiles npm start handed Compose, and the scale overlay's mark", () => {
    expect(readCapacityPlanInstall(COMPOSE_APP)).toEqual({
      kind: ServerInstallKind.DockerCompose,
      helm: null,
      compose: {
        composeFile:
          "docker-compose.yml:docker-compose.scale.yml:docker-compose.override.yml",
        composeProfiles: "worker,clamav",
        pathSeparator: null,
        hasScaleOverlay: true,
        tiersHandedWork: ["worker"],
      },
    });
  });

  test("a docker-compose.yml from before the marks reads as a stock config.env", () => {
    expect(
      readCapacityPlanInstall({ INSTALLED_WITH: "docker-compose" }).compose,
    ).toEqual({
      composeFile: null,
      composeProfiles: null,
      pathSeparator: null,
      hasScaleOverlay: false,
      tiersHandedWork: [],
    });
  });
});

describe("the tiers config.env hands work to", () => {
  test("are read as the app reads its settings", () => {
    expect(
      readTiersHandedWork({
        DISABLE_QUEUE_WORKERS: "TRUE",
        WORKER_QUEUES: "-critical",
        TELEMETRY_WRITER_URL: "http://telemetry-writer:3002",
        DATABASE_HOST: "PgBouncer",
      }),
    ).toEqual(["worker", "critical-worker", "telemetry-writer", "pgbouncer"]);
  });

  test("none on a stock config.env", () => {
    expect(
      readTiersHandedWork({
        DISABLE_QUEUE_WORKERS: "false",
        WORKER_QUEUES: "",
        TELEMETRY_WRITER_URL: "",
        DATABASE_HOST: "postgres",
      }),
    ).toEqual([]);
  });
});

describe("elsewhere", () => {
  test("neither Helm nor Compose facts", () => {
    expect(readCapacityPlanInstall({})).toEqual({
      kind: ServerInstallKind.Unknown,
      helm: null,
      compose: null,
    });
  });
});
