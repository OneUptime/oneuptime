import {
  buildClickhouseTieredStorageSummary,
  classifyClickhouseDiskTier,
  ClickhouseTieredStorageDisk,
  ClickhouseTieredStorageSummary,
  ClickhouseTieredStorageWarning,
  getClickhouseTieredStorage,
  scrubClickhouseDiskPath,
} from "App/API/AdminHealthProbes";
import { ClickhouseAppInstance } from "Common/Server/Infrastructure/ClickhouseDatabase";
import { JSONObject } from "Common/Types/JSON";
import { describe, expect, it, jest } from "@jest/globals";

const GIB: number = 1024 * 1024 * 1024;

describe("ClickHouse S3/Ceph cold-tier storage health probe", () => {
  describe("classifyClickhouseDiskTier & scrubClickhouseDiskPath", () => {
    it("classifies local, object-storage, and cache disks accurately", () => {
      expect(classifyClickhouseDiskTier("default", "local")).toBe("hot");
      expect(classifyClickhouseDiskTier("nvme_hot", "local")).toBe("hot");
      expect(classifyClickhouseDiskTier("cold_object_storage", "s3")).toBe(
        "cold",
      );
      expect(classifyClickhouseDiskTier("cold_ceph", "object_storage")).toBe(
        "cold",
      );
      expect(classifyClickhouseDiskTier("cold_az", "azure_blob_storage")).toBe(
        "cold",
      );
      expect(classifyClickhouseDiskTier("cold_cache", "cache")).toBe("cache");
      expect(classifyClickhouseDiskTier("s3_read_cache", "local")).toBe(
        "cache",
      );
    });

    it("scrubs embedded URL credentials and AWS keys from disk paths", () => {
      expect(
        scrubClickhouseDiskPath(
          "https://AKIAIOSFODNN7EXAMPLE:superSecretKey123@ceph-rgw.internal/bucket/",
        ),
      ).not.toContain("superSecretKey123");
      expect(
        scrubClickhouseDiskPath(
          "https://AKIAIOSFODNN7EXAMPLE:superSecretKey123@ceph-rgw.internal/bucket/",
        ),
      ).not.toContain("AKIAIOSFODNN7EXAMPLE");
      expect(
        scrubClickhouseDiskPath("/var/lib/clickhouse/disks/cold_cache/"),
      ).toBe("/var/lib/clickhouse/disks/cold_cache/");
    });
  });

  describe("buildClickhouseTieredStorageSummary", () => {
    it("marks hasObjectStorage=false and produces no warnings for single-disk ClickHouse", () => {
      const summary: ClickhouseTieredStorageSummary =
        buildClickhouseTieredStorageSummary({
          diskRows: [
            {
              host: "clickhouse-0",
              name: "default",
              path: "/var/lib/clickhouse/",
              free_space: String(80 * GIB),
              total_space: String(100 * GIB),
              keep_free_space: "0",
              type: "local",
              cache_path: "",
            },
          ],
          policyRows: [
            {
              policy_name: "default",
              volume_name: "default",
              volume_priority: 1,
              disks: ["default"],
              move_factor: 0,
            },
          ],
          perNodePartRows: [
            {
              host: "clickhouse-0",
              disk_name: "default",
              bytes_on_disk: String(15 * GIB),
              parts: "42",
            },
          ],
        });

      expect(summary.hasObjectStorage).toBe(false);
      expect(summary.hotBytesInBytes).toBe(15 * GIB);
      expect(summary.coldBytesInBytes).toBe(0);
      expect(summary.cacheUsedInBytes).toBeNull();
      expect(summary.cacheTotalInBytes).toBeNull();
      expect(summary.warnings).toEqual([]);
    });

    it("aggregates hot vs. cold bytes across clustered replicas without double-counting and surfaces read-cache & warnings", () => {
      const summary: ClickhouseTieredStorageSummary =
        buildClickhouseTieredStorageSummary({
          diskRows: [
            {
              host: "chi-oneuptime-0-0",
              name: "default",
              path: "/var/lib/clickhouse/",
              free_space: String(15 * GIB),
              total_space: String(100 * GIB),
              keep_free_space: String(2 * GIB),
              type: "local",
              cache_path: "",
            },
            {
              host: "chi-oneuptime-0-0",
              name: "cold_object_storage",
              path: "https://ceph-rgw.internal/clickhouse/",
              free_space: "18446744073709551615",
              total_space: "18446744073709551615",
              keep_free_space: "0",
              type: "object_storage",
              cache_path: "/var/lib/clickhouse/disks/cold_cache/",
            },
            {
              host: "chi-oneuptime-0-0",
              name: "cold_cache",
              path: "/var/lib/clickhouse/disks/cold_cache/",
              free_space: String(6 * GIB),
              total_space: String(10 * GIB),
              keep_free_space: "0",
              type: "cache",
              cache_path: "",
            },
            {
              host: "chi-oneuptime-0-1",
              name: "default",
              path: "/var/lib/clickhouse/",
              free_space: String(50 * GIB),
              total_space: String(100 * GIB),
              keep_free_space: String(2 * GIB),
              type: "local",
              cache_path: "",
            },
            {
              host: "chi-oneuptime-0-1",
              name: "cold_object_storage",
              path: "https://ceph-rgw.internal/clickhouse/",
              free_space: "18446744073709551615",
              total_space: "18446744073709551615",
              keep_free_space: "0",
              type: "object_storage",
              cache_path: "/var/lib/clickhouse/disks/cold_cache/",
            },
          ],
          policyRows: [
            {
              policy_name: "hot_to_cold",
              volume_name: "hot",
              volume_priority: 1,
              disks: ["default"],
              move_factor: 0.2,
            },
            {
              policy_name: "hot_to_cold",
              volume_name: "cold",
              volume_priority: 2,
              disks: ["cold_object_storage", "missing_archive_disk"],
              move_factor: 0.2,
            },
          ],
          perNodePartRows: [
            {
              host: "chi-oneuptime-0-0",
              disk_name: "default",
              bytes_on_disk: String(20 * GIB),
              parts: "120",
            },
            {
              host: "chi-oneuptime-0-0",
              disk_name: "cold_object_storage",
              bytes_on_disk: String(300 * GIB),
              parts: "800",
            },
            {
              host: "chi-oneuptime-0-1",
              disk_name: "default",
              bytes_on_disk: String(20 * GIB),
              parts: "120",
            },
            {
              host: "chi-oneuptime-0-1",
              disk_name: "cold_object_storage",
              bytes_on_disk: String(300 * GIB),
              parts: "800",
            },
          ],
          // Per-shard logical footprint (no 2x replica double-counting)
          clusterPartRows: [
            { disk_name: "default", bytes_on_disk: String(20 * GIB) },
            {
              disk_name: "cold_object_storage",
              bytes_on_disk: String(300 * GIB),
            },
          ],
        });

      expect(summary.hasObjectStorage).toBe(true);
      expect(summary.hotBytesInBytes).toBe(20 * GIB);
      expect(summary.coldBytesInBytes).toBe(300 * GIB);
      expect(summary.cacheUsedInBytes).toBe(4 * GIB);
      expect(summary.cacheTotalInBytes).toBe(10 * GIB);

      // Remote UInt64 max normalized to null so UI doesn't render "16 EB"
      const coldDisk: ClickhouseTieredStorageDisk | undefined =
        summary.disks.find((d: ClickhouseTieredStorageDisk): boolean => {
          return d.name === "cold_object_storage";
        });
      expect(coldDisk?.freeInBytes).toBeNull();
      expect(coldDisk?.totalInBytes).toBeNull();
      expect(coldDisk?.cachePath).toBe("/var/lib/clickhouse/disks/cold_cache/");

      // Warnings: hot disk at 15% free (below 20% moveFactor) + missing policy disk
      expect(
        summary.warnings.map((w: ClickhouseTieredStorageWarning): string => {
          return w.code;
        }),
      ).toEqual(
        expect.arrayContaining([
          "hot-disk-near-move-threshold",
          "cold-disk-unavailable",
        ]),
      );
    });
  });

  describe("getClickhouseTieredStorage fallback querying", () => {
    it("falls back to standalone system.disks when clusterAllReplicas fails", async () => {
      const queries: Array<string> = [];
      const mockClient: NonNullable<
        ReturnType<typeof ClickhouseAppInstance.getDataSource>
      > = {
        query: jest.fn(async (opts: { query: string }) => {
          queries.push(opts.query);

          if (
            opts.query.includes("clusterAllReplicas(") ||
            opts.query.includes("cluster(")
          ) {
            throw new Error("Cluster not configured");
          }

          if (opts.query.includes("FROM system.disks")) {
            return {
              json: async (): Promise<{ data: Array<JSONObject> }> => {
                return {
                  data: [
                    {
                      host: "ch-standalone",
                      name: "default",
                      path: "/var/lib/clickhouse/",
                      free_space: String(40 * GIB),
                      total_space: String(100 * GIB),
                      keep_free_space: "0",
                      type: "local",
                      cache_path: "",
                    },
                    {
                      host: "ch-standalone",
                      name: "cold_s3",
                      path: "https://minio.internal/telemetry/",
                      free_space: "0",
                      total_space: "0",
                      keep_free_space: "0",
                      type: "s3",
                      cache_path: "/var/lib/clickhouse/cache/",
                    },
                  ],
                };
              },
            };
          }

          if (opts.query.includes("FROM system.storage_policies")) {
            return {
              json: async (): Promise<{ data: Array<JSONObject> }> => {
                return {
                  data: [
                    {
                      policy_name: "hot_to_cold",
                      volume_name: "hot",
                      volume_priority: 1,
                      disks: ["default"],
                      move_factor: 0.2,
                    },
                    {
                      policy_name: "hot_to_cold",
                      volume_name: "cold",
                      volume_priority: 2,
                      disks: ["cold_s3"],
                      move_factor: 0.2,
                    },
                  ],
                };
              },
            };
          }

          return {
            json: async (): Promise<{ data: Array<JSONObject> }> => {
              return {
                data: [
                  {
                    host: "ch-standalone",
                    disk_name: "default",
                    bytes_on_disk: String(10 * GIB),
                    parts: "12",
                  },
                  {
                    host: "ch-standalone",
                    disk_name: "cold_s3",
                    bytes_on_disk: String(90 * GIB),
                    parts: "180",
                  },
                ],
              };
            },
          };
        }),
      } as unknown as NonNullable<
        ReturnType<typeof ClickhouseAppInstance.getDataSource>
      >;

      const summary: ClickhouseTieredStorageSummary =
        await getClickhouseTieredStorage({
          client: mockClient,
          clusterNameLiteral: "oneuptime",
          databaseNameLiteral: "oneuptime",
        });

      expect(summary.hasObjectStorage).toBe(true);
      expect(summary.hotBytesInBytes).toBe(10 * GIB);
      expect(summary.coldBytesInBytes).toBe(90 * GIB);
      expect(summary.policies).toHaveLength(2);
      expect(summary.warnings).toEqual([]);
      expect(
        queries.some((q: string) => {
          return q.includes("FROM system.disks");
        }),
      ).toBe(true);
    });
  });
});
