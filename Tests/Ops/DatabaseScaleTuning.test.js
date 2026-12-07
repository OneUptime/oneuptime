"use strict";

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const { parseXml, childText } = require("./Utils/Xml.js");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

function readFile(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

describe("PostgreSQL, Valkey, and ClickHouse compose scale tuning", () => {
  const compose = yaml.load(readFile("docker-compose.base.yml"));

  test("postgres service configures shm_size and SSD/OLTP scale flags", () => {
    const pg = compose.services.postgres;
    expect(pg.shm_size).toBe("${POSTGRES_SHM_SIZE:-512m}");
    expect(Array.isArray(pg.command)).toBe(true);

    const joined = pg.command.join(" ");
    for (const flag of [
      "max_connections=${POSTGRES_MAX_CONNECTIONS:-500}",
      "shared_buffers=${POSTGRES_SHARED_BUFFERS:-256MB}",
      "effective_cache_size=${POSTGRES_EFFECTIVE_CACHE_SIZE:-3GB}",
      "work_mem=${POSTGRES_WORK_MEM:-4MB}",
      "maintenance_work_mem=${POSTGRES_MAINTENANCE_WORK_MEM:-128MB}",
      "random_page_cost=1.1",
      "effective_io_concurrency=200",
      "wal_compression=on",
      "checkpoint_completion_target=0.9",
      "jit=off",
      "lock_timeout=3s",
      "idle_in_transaction_session_timeout=60s",
      "autovacuum_max_workers=${POSTGRES_AUTOVACUUM_MAX_WORKERS:-4}",
      "autovacuum_vacuum_scale_factor=0.05",
      "autovacuum_analyze_scale_factor=0.02",
      "autovacuum_vacuum_cost_limit=1000",
      "autovacuum_work_mem=${POSTGRES_AUTOVACUUM_WORK_MEM:-128MB}",
      "log_min_duration_statement=1000",
    ]) {
      expect(joined).toContain(flag);
    }
  });

  test("valkey service enables lazyfree, active defragmentation, and TCP keepalive", () => {
    const cmd = compose.services.valkey.command;
    for (const flag of [
      "--lazyfree-lazy-eviction yes",
      "--lazyfree-lazy-expire yes",
      "--lazyfree-lazy-server-del yes",
      "--lazyfree-lazy-user-del yes",
      "--lazyfree-lazy-user-flush yes",
      "--activedefrag yes",
      "--active-defrag-ignore-bytes 100mb",
      "--active-defrag-threshold-lower 10",
      "--active-defrag-threshold-upper 100",
      "--tcp-keepalive 60",
    ]) {
      expect(cmd).toContain(flag);
    }
  });

  test("ingress service caps its PostgreSQL pool size below the app default", () => {
    expect(
      compose.services.ingress.environment.DATABASE_MAX_OPEN_CONNECTIONS,
    ).toBe("${INGRESS_DATABASE_MAX_OPEN_CONNECTIONS:-5}");
  });

  test("ClickHouse memory-and-concurrency.xml is valid XML and mounted in compose and perf stack", () => {
    const xmlPath = "Clickhouse/config.d/memory-and-concurrency.xml";
    const root = parseXml(readFile(xmlPath), xmlPath);
    expect(root.name).toBe("clickhouse");
    expect(childText(root, "max_concurrent_queries")).toBe("10000");
    expect(childText(root, "max_server_memory_usage_to_ram_ratio")).toBe("0.8");
    // No absolute cap unless config.env sets one (#12131).
    expect(childText(root, "max_server_memory_usage")).toBe("0");
    expect(childText(root, "uncompressed_cache_size")).toBe("0");
    expect(childText(root, "mark_cache_size")).toBe("536870912");
    expect(childText(root, "index_mark_cache_size")).toBe("268435456");

    expect(compose.services.clickhouse.volumes).toContain(
      "./Clickhouse/config.d/memory-and-concurrency.xml:/etc/clickhouse-server/config.d/memory-and-concurrency.xml",
    );
    expect(readFile("Scripts/Perf/stack.sh")).toContain(
      "Clickhouse/config.d/memory-and-concurrency.xml:/etc/clickhouse-server/config.d/memory-and-concurrency.xml:ro",
    );
    expect(readFile("Clickhouse/config.xml")).toContain(
      "<uncompressed_cache_size>0</uncompressed_cache_size>",
    );
    expect(readFile("Clickhouse/config.xml")).toContain(
      "<total_memory_profiler_step>0</total_memory_profiler_step>",
    );
  });

  test("ClickHouse distributed-insert-tuning.xml includes async-insert and external spill bounds", () => {
    const xmlPath = "Clickhouse/users.d/distributed-insert-tuning.xml";
    const text = readFile(xmlPath);
    parseXml(text, xmlPath);
    expect(text).toContain(
      "<async_insert_max_data_size>104857600</async_insert_max_data_size>",
    );
    expect(text).toContain(
      "<async_insert_busy_timeout_ms>1000</async_insert_busy_timeout_ms>",
    );
    expect(text).toContain(
      "<max_bytes_before_external_group_by>2147483648</max_bytes_before_external_group_by>",
    );
    expect(text).toContain(
      "<max_bytes_before_external_sort>2147483648</max_bytes_before_external_sort>",
    );
  });
});
