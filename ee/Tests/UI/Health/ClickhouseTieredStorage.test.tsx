import ClickhouseCluster from "../../../AdminDashboard/Health/ClickhouseCluster";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/UI/Utils/API/API";
import "@testing-library/jest-dom";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

const GIB: number = 1024 * 1024 * 1024;

describe("ClickhouseCluster tiered storage UI", () => {
  beforeEach(() => {
    jest.clearAllMocks();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  it("keeps single-disk ClickHouse installations uncluttered without rendering the tiered storage card", async () => {
    const payload: JSONObject = {
      connected: true,
      clusterName: "oneuptime",
      clusters: [
        {
          shardNum: 1,
          replicaNum: 1,
          hostName: "oneuptime-clickhouse-0",
          errorsCount: 0,
          estimatedRecoveryTime: 0,
          dataSizeInBytes: 4 * GIB,
          diskFreeInBytes: 80 * GIB,
          diskTotalInBytes: 100 * GIB,
        },
      ],
      distributedDdlQueue: { unfinished: 0, byStatus: [], items: [] },
      unhealthyReplicas: [],
      keeperConnection: [],
      tieredStorage: {
        hasObjectStorage: false,
        hotBytesInBytes: 4 * GIB,
        coldBytesInBytes: 0,
        cacheUsedInBytes: null,
        cacheTotalInBytes: null,
        disks: [
          {
            host: "oneuptime-clickhouse-0",
            name: "default",
            type: "local",
            tier: "hot",
            path: "/var/lib/clickhouse/",
            cachePath: null,
            bytesOnDisk: 4 * GIB,
            activeParts: 18,
            freeInBytes: 80 * GIB,
            totalInBytes: 100 * GIB,
            keepFreeInBytes: 0,
          },
        ],
        policies: [],
        warnings: [],
      },
    };

    jest
      .spyOn(API, "get")
      .mockResolvedValue(
        new HTTPResponse<JSONObject>(200, payload, {}) as never,
      );

    render(<ClickhouseCluster />);

    expect(
      await screen.findByText("oneuptime-clickhouse-0"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("clickhouse-tiered-storage"),
    ).not.toBeInTheDocument();
  });

  it("displays hot vs. cold bytes, read cache, disk types, storage policies, and warnings when object storage is configured", async () => {
    const payload: JSONObject = {
      connected: true,
      clusterName: "oneuptime",
      clusters: [
        {
          shardNum: 1,
          replicaNum: 1,
          hostName: "chi-oneuptime-0-0",
          errorsCount: 0,
          estimatedRecoveryTime: 0,
          dataSizeInBytes: 320 * GIB,
          diskFreeInBytes: 15 * GIB,
          diskTotalInBytes: 100 * GIB,
        },
      ],
      distributedDdlQueue: { unfinished: 0, byStatus: [], items: [] },
      unhealthyReplicas: [],
      keeperConnection: [],
      tieredStorage: {
        hasObjectStorage: true,
        hotBytesInBytes: 20 * GIB,
        coldBytesInBytes: 300 * GIB,
        cacheUsedInBytes: 4 * GIB,
        cacheTotalInBytes: 10 * GIB,
        disks: [
          {
            host: "chi-oneuptime-0-0",
            name: "default",
            type: "local",
            tier: "hot",
            path: "/var/lib/clickhouse/",
            cachePath: null,
            bytesOnDisk: 20 * GIB,
            activeParts: 120,
            freeInBytes: 15 * GIB,
            totalInBytes: 100 * GIB,
            keepFreeInBytes: 2 * GIB,
          },
          {
            host: "chi-oneuptime-0-0",
            name: "cold_object_storage",
            type: "object_storage",
            tier: "cold",
            path: "https://ceph-rgw.internal/clickhouse/",
            cachePath: "/var/lib/clickhouse/disks/cold_cache/",
            bytesOnDisk: 300 * GIB,
            activeParts: 800,
            freeInBytes: null,
            totalInBytes: null,
            keepFreeInBytes: 0,
          },
        ],
        policies: [
          {
            policyName: "hot_to_cold",
            volumeName: "hot",
            volumePriority: 1,
            disks: ["default"],
            moveFactor: 0.2,
          },
          {
            policyName: "hot_to_cold",
            volumeName: "cold",
            volumePriority: 2,
            disks: ["cold_object_storage"],
            moveFactor: 0.2,
          },
        ],
        warnings: [
          {
            code: "hot-disk-near-move-threshold",
            diskName: "default",
            host: "chi-oneuptime-0-0",
            message:
              'Hot disk "default" on chi-oneuptime-0-0 has 15% free space (move threshold 20%).',
          },
        ],
      },
    };

    jest
      .spyOn(API, "get")
      .mockResolvedValue(
        new HTTPResponse<JSONObject>(200, payload, {}) as never,
      );

    render(<ClickhouseCluster />);

    expect(
      await screen.findByTestId("clickhouse-tiered-storage"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("clickhouse-hot-bytes").textContent).toBe(
      "20\u00A0GB",
    );
    expect(screen.getByTestId("clickhouse-cold-bytes").textContent).toBe(
      "300\u00A0GB",
    );
    expect(screen.getByTestId("clickhouse-cache-usage").textContent).toBe(
      "4.0\u00A0GB / 10\u00A0GB",
    );
    expect(
      screen.getByTestId("clickhouse-tiered-storage-warnings"),
    ).toHaveTextContent("move threshold 20%");
    expect(screen.getByText("cold_object_storage")).toBeInTheDocument();
    expect(screen.getByText("object_storage")).toBeInTheDocument();
    expect(screen.getByText("hot_to_cold · cold")).toBeInTheDocument();
  });

  it("renders EmptyFigure for cold share when hot and cold storage have zero bytes", async () => {
    const payload: JSONObject = {
      connected: true,
      clusterName: "oneuptime",
      clusters: [],
      distributedDdlQueue: { unfinished: 0, byStatus: [], items: [] },
      unhealthyReplicas: [],
      keeperConnection: [],
      tieredStorage: {
        hasObjectStorage: true,
        hotBytesInBytes: 0,
        coldBytesInBytes: 0,
        cacheUsedInBytes: null,
        cacheTotalInBytes: null,
        disks: [
          {
            host: "chi-oneuptime-0-0",
            name: "cold_s3",
            type: "s3",
            tier: "cold",
            path: "https://s3.internal/clickhouse/",
            cachePath: null,
            bytesOnDisk: 0,
            activeParts: 0,
            freeInBytes: null,
            totalInBytes: null,
            keepFreeInBytes: 0,
          },
        ],
        policies: [],
        warnings: [],
      },
    };

    jest
      .spyOn(API, "get")
      .mockResolvedValue(
        new HTTPResponse<JSONObject>(200, payload, {}) as never,
      );

    render(<ClickhouseCluster />);

    expect(
      await screen.findByTestId("clickhouse-tiered-storage"),
    ).toBeInTheDocument();
    const coldShare: HTMLElement = screen.getByTestId("clickhouse-cold-share");
    expect(
      coldShare.querySelector('[data-testid="empty-figure"]'),
    ).not.toBeNull();
  });
});
