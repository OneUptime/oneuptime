import {
  StorageArrayHttpRequest,
  StorageArrayHttpResponse,
  StorageArrayTransport,
} from "../../../../../../Utils/StorageArray/StorageArrayTransport";
import { HPE_NIMBLE_AUTH_HEADER } from "../../../../../../Utils/StorageArray/HPE/Nimble/HpeNimbleClient";
import { JSONObject } from "Common/Types/JSON";

export interface FakeHpeNimbleOptions {
  validUsername?: string | undefined;
  validPassword?: string | undefined;
  tokenId?: string | undefined;
  sessionToken?: string | undefined;
  groups?: Array<JSONObject> | undefined;
  arrays?: Array<JSONObject> | undefined;
  pools?: Array<JSONObject> | undefined;
  volumes?: Array<JSONObject> | undefined;
  initiatorGroups?: Array<JSONObject> | undefined;
  controllers?: Array<JSONObject> | undefined;
  disks?: Array<JSONObject> | undefined;
  shelves?: Array<JSONObject> | undefined;
  networkInterfaces?: Array<JSONObject> | undefined;
  fibreChannelPorts?: Array<JSONObject> | null | undefined;
  replicationPartners?: Array<JSONObject> | undefined;
  alarms?: Array<JSONObject> | undefined;
  pageSizeOverride?: number | undefined;
  statusOverrides?:
    | Record<string, { status: number; body?: string }>
    | undefined;
  notRestApi?: boolean | undefined;
}

export interface FakeHpeNimbleServer {
  transport: StorageArrayTransport;
  calls: Array<{ method: string; path: string }>;
  loginCount: () => number;
  logoutCount: () => number;
  activeSessions: () => number;
}

export function defaultAlletra6030Fixtures(): FakeHpeNimbleOptions {
  const TiB: number = 1024 * 1024 * 1024 * 1024;
  return {
    validUsername: "oneuptime",
    validPassword: "secret-password",
    groups: [
      {
        id: "0a00000000000004d3000000000000000000000001",
        name: "alletra6030-prod",
        version_current: "6.1.2.100-1048292-opt",
        usable_capacity_bytes: 80 * TiB,
        compressed_vol_usage_bytes: 28 * TiB,
        compressed_snap_usage_bytes: 4 * TiB,
        compression_ratio: 2.5,
        dedupe_ratio: 1.8,
        data_reduction_ratio: 4.5,
      },
    ],
    arrays: [
      {
        id: "0900000000000004d3000000000000000000000001",
        name: "alletra6030-prod",
        serial: "AF-209999",
        model: "Alletra 6030",
        extended_model: "Alletra 6030-2F-46T",
        version: "6.1.2.100-1048292-opt",
        role: "leader",
        status: "reachable",
        usable_capacity_bytes: 80 * TiB,
      },
    ],
    pools: [
      {
        id: "p1",
        name: "default",
        capacity: 80 * TiB,
        usage: 32 * TiB,
        free_space: 48 * TiB,
        vol_count: 2,
        usage_valid: true,
        all_flash: true,
        dedupe_enabled: true,
      },
    ],
    volumes: [
      {
        id: "v1",
        name: "sql-prod-01",
        serial_number: "a1b2c3d4",
        pool_name: "default",
        size: 1024 * 1024, // 1 TiB in MiB
        vol_usage_compressed_bytes: 300 * 1024 * 1024 * 1024,
        snap_usage_compressed_bytes: 50 * 1024 * 1024 * 1024,
        data_reduction_ratio: 4.6,
        online: true,
        vol_state: "online",
        thinly_provisioned: true,
        dedupe_enabled: true,
        perfpolicy_name: "SQL Server",
        access_control_records: [{ initiator_group_name: "esxi-cluster" }],
        avg_stats_last_5mins: {
          read_iops: 1000,
          write_iops: 500,
          read_throughput: 80_000_000,
          write_throughput: 40_000_000,
          read_latency: 400,
          write_latency: 600,
        },
      },
      {
        id: "v2",
        name: "vmfs-prod-02",
        serial_number: "e5f6a7b8",
        pool_name: "default",
        size: 2 * 1024 * 1024, // 2 TiB in MiB
        vol_usage_compressed_bytes: 600 * 1024 * 1024 * 1024,
        snap_usage_compressed_bytes: 100 * 1024 * 1024 * 1024,
        data_reduction_ratio: 3.9,
        online: true,
        vol_state: "online",
        thinly_provisioned: true,
        dedupe_enabled: true,
        perfpolicy_name: "VMware ESX 5",
        access_control_records: [{ initiator_group_name: "esxi-cluster" }],
        avg_stats_last_5mins: {
          read_iops: 3000,
          write_iops: 500,
          read_throughput: 160_000_000,
          write_throughput: 30_000_000,
          read_latency: 800,
          write_latency: 1000,
        },
      },
    ],
    initiatorGroups: [
      {
        id: "ig1",
        name: "esxi-cluster",
        access_protocol: "fc",
        fc_initiators: [
          { wwpn: "50:01:43:80:01:02:03:04" },
          { wwpn: "50:01:43:80:01:02:03:05" },
        ],
        iscsi_initiators: [],
      },
    ],
    controllers: [
      {
        id: "c1",
        name: "A",
        array_name: "alletra6030-prod",
        state: "active",
        model: "Alletra 6030",
        version: "6.1.2.100-1048292-opt",
        power_status: "power_ok",
        fan_status: "fan_okay",
        temp_status: "temperature_okay",
        nvdimm_battery_status: "ok",
        temperature_sensors: [{ name: "CPU", current_value: 46 }],
      },
      {
        id: "c2",
        name: "B",
        array_name: "alletra6030-prod",
        state: "standby",
        model: "Alletra 6030",
        version: "6.1.2.100-1048292-opt",
        power_status: "power_failed",
        fan_status: "fan_okay",
        temp_status: "temperature_okay",
        nvdimm_battery_status: "ok",
        temperature_sensors: [{ name: "CPU", current_value: 41 }],
      },
    ],
    disks: [
      {
        id: "d1",
        serial: "S001",
        array_name: "alletra6030-prod",
        shelf_location: "Head",
        slot: 1,
        type: "ssd",
        state: "in use",
        raid_state: "okay",
        size: 3_840_000_000_000,
        model: "MZILT3T8",
        firmware_version: "4P01",
        temperature: 32,
      },
      {
        id: "d2",
        serial: "S002",
        array_name: "alletra6030-prod",
        shelf_location: "Head",
        slot: 2,
        type: "ssd",
        state: "failed",
        raid_state: "faulty",
        size: 3_840_000_000_000,
        model: "MZILT3T8",
        firmware_version: "4P01",
        temperature: 36,
      },
    ],
    shelves: [
      {
        id: "s1",
        array_name: "alletra6030-prod",
        shelf_serial: "SH-001",
        model_ext: "ES4-46T",
        chassis_type: "head",
        status: "OK",
        psu_overall_status: "ok",
        fan_overall_status: "ok",
        temp_overall_status: "ok",
        ctrlrs: [{ ctrlr_sensors: [{ current_value: 28 }] }],
      },
    ],
    networkInterfaces: [
      {
        id: "n1",
        name: "eth1a",
        array_name: "alletra6030-prod",
        controller_name: "A",
        nic_type: "mgmt",
        link_status: "link_status_up",
        link_speed: "link_speed_10000M",
        ip_list: [{ ip: "10.0.0.10" }],
        is_present: true,
      },
      {
        id: "n2",
        name: "eth2b",
        array_name: "alletra6030-prod",
        controller_name: "B",
        nic_type: "data",
        link_status: "link_status_down",
        link_speed: "link_speed_10000M",
        ip_list: [{ ip: "10.0.1.10" }],
        is_present: true,
      },
      {
        id: "n3",
        name: "eth3c",
        array_name: "alletra6030-prod",
        controller_name: "A",
        nic_type: "data",
        link_status: "link_status_down",
        link_speed: "link_speed_10000M",
        ip_list: [],
        is_present: true,
      },
    ],
    fibreChannelPorts: [
      {
        id: "fc1",
        name: "fc1a",
        array_name: "alletra6030-prod",
        controller_name: "A",
        online: true,
        link_info: {
          operational_status: "operational_status_operational",
          link_speed: "link_speed_32G",
        },
      },
    ],
    replicationPartners: [
      {
        id: "rp1",
        name: "dr-alletra-02",
        hostname: "dr-alletra.example.com",
        partner_type: "group",
        is_alive: false,
        paused: false,
        last_keepalive_error: "Connection timed out",
      },
    ],
    alarms: [
      {
        id: "al-1",
        status: "open",
        severity: "critical",
        category: "hardware",
        object_name: "Controller B",
        activity: "Power supply 2 failed on Controller B",
      },
      {
        id: "al-2",
        status: "open",
        severity: "warning",
        category: "capacity",
        object_name: "default",
        activity: "Pool default exceeded 80% warning mark",
      },
      {
        id: "al-3",
        status: "open",
        severity: "info",
        category: "system",
        object_name: "alletra6030-prod",
        activity: "Scheduled snapshot completed",
      },
      {
        id: "al-4",
        status: "acknowledged",
        severity: "critical",
        category: "hardware",
        object_name: "Controller A",
        activity: "Previously acknowledged issue",
      },
    ],
  };
}

export function createFakeHpeNimble(
  overrides: FakeHpeNimbleOptions = {},
): FakeHpeNimbleServer {
  const cfg: FakeHpeNimbleOptions = {
    ...defaultAlletra6030Fixtures(),
    ...overrides,
  };
  const tokenId: string = cfg.tokenId || "tok-12345";
  const sessionToken: string =
    cfg.sessionToken || "nimble-secret-session-token";
  const validUser: string = cfg.validUsername || "oneuptime";
  const validPass: string = cfg.validPassword || "secret-password";

  const calls: Array<{ method: string; path: string }> = [];
  let logins: number = 0;
  let logouts: number = 0;
  const liveTokens: Set<string> = new Set();

  const json: (status: number, data: unknown) => StorageArrayHttpResponse = (
    status: number,
    data: unknown,
  ): StorageArrayHttpResponse => {
    return {
      status,
      headers: { "content-type": "application/json" },
      body: JSON.stringify(data),
    };
  };

  const paginate: (
    items: Array<JSONObject>,
    query: URLSearchParams,
  ) => StorageArrayHttpResponse = (
    items: Array<JSONObject>,
    query: URLSearchParams,
  ): StorageArrayHttpResponse => {
    const startRow: number = Number(query.get("startRow") || "0");
    const pageSize: number =
      cfg.pageSizeOverride || Number(query.get("pageSize") || "500");
    const slice: Array<JSONObject> = items.slice(startRow, startRow + pageSize);
    return json(200, {
      data: slice,
      startRow,
      endRow: startRow + slice.length,
      totalRows: items.length,
    });
  };

  const transport: StorageArrayTransport = async (
    req: StorageArrayHttpRequest,
  ): Promise<StorageArrayHttpResponse> => {
    calls.push({ method: req.method, path: req.path });

    if (cfg.notRestApi) {
      return {
        status: 200,
        headers: { "content-type": "text/html" },
        body: "<html><body>Not Nimble</body></html>",
      };
    }

    const [pathname, queryStr] = req.path.split("?");
    const query: URLSearchParams = new URLSearchParams(queryStr || "");
    const cleanPath: string = pathname || req.path;

    const override: { status: number; body?: string } | undefined =
      cfg.statusOverrides?.[cleanPath];
    if (override) {
      return {
        status: override.status,
        headers: { "content-type": "application/json" },
        body:
          override.body ??
          JSON.stringify({
            messages: [{ code: "SM_err", text: `Error ${override.status}` }],
          }),
      };
    }

    if (req.method === "POST" && cleanPath === "/v1/tokens") {
      const parsed: JSONObject = JSON.parse(req.body || "{}") as JSONObject;
      const dataObj: JSONObject = (parsed["data"] as JSONObject) || {};
      if (
        dataObj["username"] !== validUser ||
        dataObj["password"] !== validPass
      ) {
        return json(401, {
          messages: [
            { code: "SM_http_unauthorized", text: "Invalid credentials" },
          ],
        });
      }
      logins++;
      liveTokens.add(sessionToken);
      return json(201, {
        data: {
          id: tokenId,
          session_token: sessionToken,
          username: validUser,
        },
      });
    }

    const authHeader: string | undefined = req.headers[HPE_NIMBLE_AUTH_HEADER];
    if (!authHeader || !liveTokens.has(authHeader)) {
      return json(401, {
        messages: [{ code: "SM_http_unauthorized", text: "Missing token" }],
      });
    }

    if (req.method === "DELETE" && cleanPath === `/v1/tokens/${tokenId}`) {
      liveTokens.delete(authHeader);
      logouts++;
      return json(200, { data: {} });
    }

    if (req.method === "GET") {
      switch (cleanPath) {
        case "/v1/groups/detail":
          return paginate(cfg.groups || [], query);
        case "/v1/arrays/detail":
          return paginate(cfg.arrays || [], query);
        case "/v1/pools/detail":
          return paginate(cfg.pools || [], query);
        case "/v1/volumes/detail":
          return paginate(cfg.volumes || [], query);
        case "/v1/initiator_groups/detail":
          return paginate(cfg.initiatorGroups || [], query);
        case "/v1/controllers/detail":
          return paginate(cfg.controllers || [], query);
        case "/v1/disks/detail":
          return paginate(cfg.disks || [], query);
        case "/v1/shelves/detail":
          return paginate(cfg.shelves || [], query);
        case "/v1/network_interfaces/detail":
          return paginate(cfg.networkInterfaces || [], query);
        case "/v1/fibre_channel_ports/detail":
          if (cfg.fibreChannelPorts === null) {
            return json(404, {
              messages: [{ code: "SM_not_found", text: "FC not supported" }],
            });
          }
          return paginate(cfg.fibreChannelPorts || [], query);
        case "/v1/replication_partners/detail":
          return paginate(cfg.replicationPartners || [], query);
        case "/v1/alarms/detail":
          return paginate(cfg.alarms || [], query);
        default:
          return json(404, {
            messages: [{ code: "SM_not_found", text: "Unknown path" }],
          });
      }
    }

    return json(405, {
      messages: [{ code: "SM_method", text: "Not allowed" }],
    });
  };

  return {
    transport,
    calls,
    loginCount: (): number => {
      return logins;
    },
    logoutCount: (): number => {
      return logouts;
    },
    activeSessions: (): number => {
      return liveTokens.size;
    },
  };
}
