import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AuditLog from "../../../Models/AnalyticsModels/AuditLog";
import ExceptionInstance from "../../../Models/AnalyticsModels/ExceptionInstance";
import AnalyticsModels from "../../../Models/AnalyticsModels/Index";
import KubernetesCostAllocation from "../../../Models/AnalyticsModels/KubernetesCostAllocation";
import MutableMetric from "../../../Models/AnalyticsModels/MutableMetric";
import NetworkFlow from "../../../Models/AnalyticsModels/NetworkFlow";
import StatementGenerator from "../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import AnalyticsTableColumn from "../../../Types/AnalyticsDatabase/TableColumn";
import { describe, expect, test } from "@jest/globals";

/*
 * EVERY COLUMN OF THESE TABLES DECLARES A CODEC, OR SAYS WHY NOT (#12232).
 *
 * A column without a codec is compressed with the server's default, LZ4.
 * On ExceptionItemV3, AuditLogV2, NetworkFlowV1 and
 * KubernetesCostAllocationV1 most were: their ids, names, fingerprints and
 * counters, which ZSTD(1) halves or better (measured on 26.7, same rows,
 * with the codecs below: ExceptionItemV3 137.6 to 81.6 bytes a row,
 * AuditLogV2 96.6 to 51.1, NetworkFlowV1 53.8 to 42.1,
 * KubernetesCostAllocationV1 23.4 to 20.2).
 *
 * A server-wide ZSTD default (config.d/compression.xml) was measured too
 * and left out: on columns that hold long runs of one value - the project,
 * the resource, the environment, a kind - LZ4 keeps them smaller, from
 * 1.4 to 6.6 times (LogItemV3's primaryEntityId 0.40 MB under LZ4, 1.19 MB
 * under ZSTD(1), per 2M rows), and those are the columns every read
 * filters on. LogItemV3 and SpanItemV3, whose large columns declare their
 * codecs already, would have grown.
 *
 * So each column of these tables declares the codec it measured smallest
 * under, or is listed below as left on LZ4, with what it holds. A column
 * added later must do one or the other. And createdAt, on every table that
 * has it, is DoubleDelta then ZSTD(1): the second a row was written,
 * nearly in order.
 */

type ModelType = { new (): AnalyticsBaseModel };

// The columns left on LZ4, by table: runs of one value, which LZ4 keeps smaller than ZSTD(1).
const LEFT_ON_LZ4: ReadonlyArray<{
  modelType: ModelType;
  columns: ReadonlyArray<string>;
}> = [
  {
    modelType: ExceptionInstance,
    // The sort key's lead, and the environment of a service, the same for all its rows.
    columns: ["projectId", "primaryEntityId", "environment"],
  },
  {
    modelType: AuditLog,
    // The project, the sort key's lead, and the kind of actor, nearly always a user.
    columns: ["projectId", "userType"],
  },
  {
    modelType: NetworkFlow,
    // The sort key's lead, the device that exported the flow, the probe that took it.
    columns: ["projectId", "networkDeviceId", "probeId"],
  },
  {
    modelType: KubernetesCostAllocation,
    /*
     * The sort key's lead, and what a cluster, a namespace or a controller
     * repeats over all its containers' rows (LZ4 keeps a namespace in a
     * sixth of what ZSTD(1) does). The few-valued ones - the shipment's
     * chunk, the engine, the pricing, the currency - take a tenth of a byte
     * a row or less under either.
     */
    columns: [
      "projectId",
      "kubernetesClusterId",
      "clusterName",
      "namespace",
      "controllerKind",
      "controllerName",
      "containerName",
      "currency",
      "shipmentId",
      "shipmentChunk",
      "costEngine",
      "costEngineService",
      "bundledEngineUnused",
      "pricingSource",
      "pricingProvider",
      "memoryPeaksFrom",
      "isCostAdjustment",
    ],
  },
];

function codecOf(column: AnalyticsTableColumn): string {
  return column.codec ? StatementGenerator.buildCodecString(column.codec) : "";
}

describe("the codecs of the telemetry tables #12232 measured", () => {
  test.each(
    LEFT_ON_LZ4.map(
      (entry: { modelType: ModelType; columns: ReadonlyArray<string> }) => {
        return {
          name: new entry.modelType().tableName,
          modelType: entry.modelType,
          columns: entry.columns,
        };
      },
    ),
  )(
    "every column of $name declares a codec, or is one left on LZ4",
    ({
      modelType,
      columns,
    }: {
      name: string;
      modelType: ModelType;
      columns: ReadonlyArray<string>;
    }) => {
      const model: AnalyticsBaseModel = new modelType();
      const codecless: Array<string> = model.tableColumns
        .filter((column: AnalyticsTableColumn): boolean => {
          return !column.codec;
        })
        .map((column: AnalyticsTableColumn): string => {
          return column.key;
        })
        .sort();

      expect(codecless).toEqual([...columns].sort());
    },
  );

  test.each(
    LEFT_ON_LZ4.map(
      (entry: { modelType: ModelType; columns: ReadonlyArray<string> }) => {
        return {
          name: new entry.modelType().tableName,
          modelType: entry.modelType,
          columns: entry.columns,
        };
      },
    ),
  )(
    "the columns $name leaves on LZ4 are its own",
    ({
      modelType,
      columns,
    }: {
      name: string;
      modelType: ModelType;
      columns: ReadonlyArray<string>;
    }) => {
      const model: AnalyticsBaseModel = new modelType();

      for (const key of columns) {
        expect(model.getTableColumn(key)).not.toBeNull();
      }
    },
  );

  test("createdAt is DoubleDelta then ZSTD(1), on every table that has it", () => {
    const withCreatedAt: Array<string> = [];

    // The registry's, and MutableMetric, whose table boot creates though the registry leaves it out.
    for (const modelType of [...AnalyticsModels, MutableMetric]) {
      const model: AnalyticsBaseModel = new modelType();
      const createdAt: AnalyticsTableColumn | null =
        model.getTableColumn("createdAt");

      if (!createdAt) {
        continue;
      }

      withCreatedAt.push(model.tableName);
      expect(`${model.tableName}: ${codecOf(createdAt)}`).toBe(
        `${model.tableName}: DoubleDelta, ZSTD(1)`,
      );
    }

    // Every table with the base columns: most of them.
    expect(withCreatedAt.length).toBeGreaterThan(10);
  });

  test("a flow's byte and packet counters are T64 then ZSTD(1), and its end ZSTD(1) alone", () => {
    const flow: AnalyticsBaseModel = new NetworkFlow();

    expect(codecOf(flow.getTableColumn("octets")!)).toBe("T64, ZSTD(1)");
    expect(codecOf(flow.getTableColumn("packets")!)).toBe("T64, ZSTD(1)");
    /*
     * Rows sort by the flow's start, and its end jumps with the flow's
     * length: DoubleDelta kept 7.15 MB of 2M ends, ZSTD(1) alone 5.19 MB.
     */
    expect(codecOf(flow.getTableColumn("flowEndAt")!)).toBe("ZSTD(1)");
  });
});
