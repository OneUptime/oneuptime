import { describe, expect, test } from "@jest/globals";
import { getOpenApiMetadata } from "@asteasolutions/zod-to-openapi";
import { ZodType } from "zod";
import AllModelTypes from "../../../Models/DatabaseModels/Index";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Host from "../../../Models/DatabaseModels/Host";
import KubernetesCluster from "../../../Models/DatabaseModels/KubernetesCluster";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorProbe from "../../../Models/DatabaseModels/MonitorProbe";
import Probe from "../../../Models/DatabaseModels/Probe";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import ServerOwned from "../../../Types/Database/ServerOwned";
import {
  getTableColumns,
  TableColumnMetadata,
} from "../../../Types/Database/TableColumn";
import Dictionary from "../../../Types/Dictionary";
import { isModelInPublicApi } from "../../../Utils/DeveloperDocs/TerraformSchema";
import {
  ModelSchema,
  ModelSchemaType,
} from "../../../Utils/Schema/ModelSchema";

/*
 * COLUMNS ONEUPTIME REWRITES AS A RECORD RUNS (TableColumnMetadata.volatile,
 * #12470).
 *
 * When an Incoming Request monitor's heartbeat was last checked, the latest
 * request it received (its checkedAt, its evaluation summary, its
 * metadata), when a host's agent last reported and what it counted, when a
 * row was last written at all (updatedAt). The Terraform and OpenTofu
 * provider kept each of them in its resources' state, so every refresh
 * moved them: `plan -refresh-only`, `plan -detailed-exitcode` after a
 * refresh and every drift-detection pipeline reported OneUptime's own
 * activity as a change to the configuration, all day, with nobody having
 * changed anything.
 *
 * A volatile column is in the spec (x-oneuptime-volatile) and the provider
 * leaves it out of its resources (Scripts/TerraformProvider: OpenAPIParser
 * .generateResourceSchema); its data sources read it still. This holds each
 * declaration to the column's permissions - one a configuration can write
 * would stay in the resource, so declaring it would say something untrue -
 * holds the spec to the models, and catches a new column named like a
 * heartbeat that declares nothing.
 */

type ModelType = new () => DatabaseBaseModel;

interface Column {
  table: string;
  name: string;
  modelType: ModelType;
  metadata: TableColumnMetadata;
  access: ColumnAccessControl | undefined;
}

// Every column of every model, once.
const COLUMNS: Array<Column> = (AllModelTypes as Array<ModelType>)
  .flatMap((modelType: ModelType): Array<Column> => {
    const model: DatabaseBaseModel = new modelType();
    const access: Dictionary<ColumnAccessControl> =
      model.getColumnAccessControlForAllColumns();

    return Object.entries(getTableColumns(model)).map(
      ([name, metadata]: [string, TableColumnMetadata]): Column => {
        return {
          table: model.tableName || modelType.name,
          name,
          modelType,
          metadata,
          access: access[name],
        };
      },
    );
  })
  .filter((column: Column, index: number, all: Array<Column>): boolean => {
    return (
      all.findIndex((other: Column): boolean => {
        return other.table === column.table && other.name === column.name;
      }) === index
    );
  });

const VOLATILE: Array<Column> = COLUMNS.filter((column: Column): boolean => {
  return column.metadata.volatile === true;
});

function nameOf(column: Column): string {
  return `${column.table}.${column.name}`;
}

// Whether no write through the API sets the column: OneUptime's alone.
function isWrittenOnlyByOneUptime(column: Column): boolean {
  if (
    column.metadata.computed ||
    column.metadata.serverOwned === ServerOwned.Always
  ) {
    return true;
  }

  return (
    (column.access?.create || []).length === 0 &&
    (column.access?.update || []).length === 0
  );
}

function schemaProperty(
  schema: ModelSchemaType,
  column: string,
): Record<string, unknown> | undefined {
  const shape: Record<string, ZodType> = (
    schema as unknown as { shape: Record<string, ZodType> }
  ).shape;
  const property: ZodType | undefined = shape[column];

  if (!property) {
    return undefined;
  }

  return (getOpenApiMetadata(property) || {}) as Record<string, unknown>;
}

/*
 * A heartbeat's name: when something last or next happened, last came,
 * was last seen, checked or refreshed (#12525: a Kubernetes cluster's
 * complianceSummaryRefreshedAt declared nothing, unnoticed).
 */
const HEARTBEAT_NAME: RegExp =
  /^(last[A-Z]\w*At|next[A-Z]\w*At|lastAlive|\w+LastSeenAt|\w+LastReceivedAt|\w+CheckedAt|\w+RefreshedAt|\w+LastMonitorAt|\w+NextMonitorAt)$/;

/*
 * Read-only columns named like a heartbeat that OneUptime does not rewrite
 * as the record runs: each with why it belongs in a resource's state.
 * None so far: lastModifiedAt, which only a person's, a key's or a
 * workflow's change moves, is left out by name.
 */
const NOT_VOLATILE: ReadonlyArray<{ column: string; why: string }> = [];

describe("Columns OneUptime rewrites as a record runs (#12470)", () => {
  test("the issue's columns are volatile: an Incoming Request monitor's latest request and heartbeat check", () => {
    const monitor: Dictionary<TableColumnMetadata> = getTableColumns(
      new Monitor(),
    );

    for (const name of [
      "incomingMonitorRequest",
      "incomingRequestMonitorHeartbeatCheckedAt",
      "incomingRequestWithSecretAt",
      "incomingRequestWithoutSecretAt",
      "incomingRequestWithoutSecretReason",
      "incomingEmailMonitorRequest",
      "incomingEmailMonitorLastEmailReceivedAt",
      "incomingEmailMonitorHeartbeatCheckedAt",
      "serverMonitorRequestReceivedAt",
      "serverMonitorResponse",
      "telemetryMonitorLastMonitorAt",
      "telemetryMonitorNextMonitorAt",
      "isAllProbesDisconnectedFromThisMonitor",
      "isNoProbeEnabledOnThisMonitor",
      "noProbeCanCheckReason",
      "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
      "disableActiveMonitoringBecauseOfManualIncident",
    ]) {
      expect({ name, volatile: monitor[name]?.volatile }).toEqual({
        name,
        volatile: true,
      });
    }
  });

  test("a monitor's configuration is not volatile", () => {
    const monitor: Dictionary<TableColumnMetadata> = getTableColumns(
      new Monitor(),
    );

    for (const name of [
      "name",
      "description",
      "monitorType",
      "monitorSteps",
      "monitoringInterval",
      "currentMonitorStatusId",
      "labels",
      "createdAt",
      "lastModifiedAt",
      "slug",
      "createdFromMonitorTemplateId",
      "incomingRequestSecretKey",
    ]) {
      expect({ name, volatile: Boolean(monitor[name]?.volatile) }).toEqual({
        name,
        volatile: false,
      });
    }
  });

  test("updatedAt, which every write moves, is volatile on every model; lastModifiedAt, which only a person's or a key's change moves, is not", () => {
    const wrong: Array<string> = [];

    for (const modelType of AllModelTypes as Array<ModelType>) {
      const columns: Dictionary<TableColumnMetadata> = getTableColumns(
        new modelType(),
      );

      if (columns["updatedAt"] && columns["updatedAt"].volatile !== true) {
        wrong.push(`${modelType.name}.updatedAt is not volatile`);
      }
      if (columns["lastModifiedAt"]?.volatile) {
        wrong.push(`${modelType.name}.lastModifiedAt is volatile`);
      }
      if (columns["createdAt"]?.volatile) {
        wrong.push(`${modelType.name}.createdAt is volatile`);
      }
    }

    expect(wrong).toEqual([]);
  });

  test("heartbeats of probes, agents and infrastructure are volatile", () => {
    expect(getTableColumns(new MonitorProbe())["lastPingAt"]?.volatile).toBe(
      true,
    );
    expect(getTableColumns(new MonitorProbe())["nextPingAt"]?.volatile).toBe(
      true,
    );
    expect(getTableColumns(new Probe())["lastAlive"]?.volatile).toBe(true);
    expect(getTableColumns(new Host())["lastSeenAt"]?.volatile).toBe(true);
    expect(getTableColumns(new Host())["latestCpuPercent"]?.volatile).toBe(
      true,
    );
    // What a host is, as its agent reports it, is no heartbeat.
    expect(Boolean(getTableColumns(new Host())["hostId"]?.volatile)).toBe(
      false,
    );
  });

  test("a Kubernetes cluster's compliance summary, when it was scored and when it is due are volatile: OneUptime rescores the cluster as it runs (#12525)", () => {
    const cluster: Dictionary<TableColumnMetadata> = getTableColumns(
      new KubernetesCluster(),
    );

    expect(cluster["complianceSummary"]?.volatile).toBe(true);
    expect(cluster["complianceSummaryRefreshedAt"]?.volatile).toBe(true);
    expect(cluster["complianceSummaryDueAt"]?.volatile).toBe(true);
    // What the cluster is, as a configuration says it, stays in state.
    expect(Boolean(cluster["name"]?.volatile)).toBe(false);
    expect(Boolean(cluster["clusterIdentifier"]?.volatile)).toBe(false);
  });

  test("an agentless host's collection status, and when it was last and is next polled, are volatile: its probe rewrites them as it polls (#13605), as a vCenter's and an OpenStack cloud's", () => {
    const host: Dictionary<TableColumnMetadata> = getTableColumns(new Host());

    for (const name of [
      "collectionStatus",
      "nextCollectionAt",
      "lastCollectionAt",
      "lastSuccessfulCollectionAt",
    ]) {
      expect({ name, volatile: host[name]?.volatile }).toEqual({
        name,
        volatile: true,
      });
    }

    // How the host is polled, as a configuration says it, stays in state.
    for (const name of [
      "collectionMethod",
      "collectionProtocol",
      "collectionAddress",
      "collectionPort",
      "collectionIntervalInMinutes",
      "collectionProbeId",
      "hostCredentialProfileId",
    ]) {
      expect({ name, volatile: Boolean(host[name]?.volatile) }).toEqual({
        name,
        volatile: false,
      });
    }
  });

  test("a column named for when it was last refreshed is held to the heartbeat rule (#12525)", () => {
    expect(HEARTBEAT_NAME.test("complianceSummaryRefreshedAt")).toBe(true);
    expect(HEARTBEAT_NAME.test("oauthLastRefreshedAt")).toBe(true);
    // A refresh's settings are no heartbeat.
    expect(HEARTBEAT_NAME.test("refreshIntervalMinutes")).toBe(false);
  });

  test("only a column no write sets is volatile: one a configuration writes would stay in the resource", () => {
    const writable: Array<string> = VOLATILE.filter(
      (column: Column): boolean => {
        return !isWrittenOnlyByOneUptime(column);
      },
    ).map(nameOf);

    expect(writable).toEqual([]);
  });

  test("a volatile column is one people can read: the data source reads it", () => {
    const unread: Array<string> = VOLATILE.filter((column: Column): boolean => {
      // Every record's own columns are read through their base schema.
      if (column.name === "updatedAt") {
        return false;
      }
      return (column.access?.read || []).length === 0;
    }).map(nameOf);

    expect(unread).toEqual([]);
  });

  test("the spec says it on the read schema of every volatile column, and on no other", () => {
    const wrong: Array<string> = [];

    for (const modelType of AllModelTypes as Array<ModelType>) {
      if (!isModelInPublicApi(modelType)) {
        continue;
      }
      const model: DatabaseBaseModel = new modelType();
      const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);
      const schema: ModelSchemaType = ModelSchema.getReadModelSchema({
        modelType,
      });
      const shape: Record<string, ZodType> = (
        schema as unknown as { shape: Record<string, ZodType> }
      ).shape;

      for (const column of Object.keys(shape)) {
        const said: unknown = schemaProperty(schema, column)?.[
          "x-oneuptime-volatile"
        ];
        const declared: boolean = columns[column]?.volatile === true;

        if ((said === true) !== declared) {
          wrong.push(
            `${model.tableName}.${column}: the spec says ${String(said)}, the model ${String(declared)}`,
          );
        }
      }
    }

    expect(wrong).toEqual([]);
  });

  test("no create or update schema offers a volatile column", () => {
    const offered: Array<string> = [];

    for (const column of VOLATILE) {
      if (!isModelInPublicApi(column.modelType)) {
        continue;
      }
      for (const [operation, schema] of [
        [
          "create",
          ModelSchema.getCreateModelSchema({ modelType: column.modelType }),
        ],
        [
          "update",
          ModelSchema.getUpdateModelSchema({ modelType: column.modelType }),
        ],
      ] as Array<[string, ModelSchemaType]>) {
        if (schemaProperty(schema, column.name)) {
          offered.push(`${nameOf(column)} is in the ${operation} schema`);
        }
      }
    }

    expect(offered).toEqual([]);
  });

  test("a read-only column named like a heartbeat declares it, or says why it belongs in state", () => {
    const exempt: Array<string> = NOT_VOLATILE.map(
      (entry: { column: string }): string => {
        return entry.column;
      },
    );
    const undeclared: Array<string> = COLUMNS.filter(
      (column: Column): boolean => {
        return (
          isModelInPublicApi(column.modelType) &&
          HEARTBEAT_NAME.test(column.name) &&
          // Moved only by a person's, a key's or a workflow's change.
          column.name !== "lastModifiedAt" &&
          !column.metadata.hideColumnInDocumentation &&
          (column.access?.read || []).length > 0 &&
          isWrittenOnlyByOneUptime(column) &&
          !column.metadata.volatile
        );
      },
    )
      .map(nameOf)
      .filter((name: string): boolean => {
        return !exempt.includes(name);
      });

    expect(undeclared).toEqual([]);
  });

  test("every exemption names a read-only heartbeat-named column that declares nothing, and says why", () => {
    for (const entry of NOT_VOLATILE) {
      const column: Column | undefined = COLUMNS.find(
        (candidate: Column): boolean => {
          return nameOf(candidate) === entry.column;
        },
      );

      expect({ column: entry.column, found: Boolean(column) }).toEqual({
        column: entry.column,
        found: true,
      });
      expect(HEARTBEAT_NAME.test(column!.name)).toBe(true);
      expect(Boolean(column!.metadata.volatile)).toBe(false);
      expect(entry.why.length).toBeGreaterThan(20);
    }
  });
});
