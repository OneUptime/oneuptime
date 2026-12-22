"use strict";

/**
 * docker-compose.low-ram.yml gives ClickHouse room for its merges with
 * monitors running (#12605).
 *
 * ClickHouse refuses what would take it over a share of its container's
 * limit, CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO: 0.7 under the overlay.
 * The overlay held ClickHouse to 768m, a cap of 537.6 MiB. Measured on
 * release 18.3.0 with 100 Website monitors checked every minute, all six
 * services recreated under the overlay over their data:
 *
 *   - ClickHouse tracked up to 423 MiB at rest (its MemoryTracking);
 *   - a merge of the monitors' metrics (MetricItemV3) into one part took up
 *     to 273 MiB (part_log's peak_memory_usage);
 *   - under 768m, ClickHouse refused that merge about once a minute, and the
 *     App's queries while it was at its cap (MEMORY_LIMIT_EXCEEDED): the
 *     App's first start failed, and `docker compose up` with it, so the
 *     ingress and the probe were left not started. With 18.3.0's ClickHouse
 *     configuration and with the next release's (#12227) alike;
 *   - under 1024m, a cap of 716.8 MiB, the App started the first time and
 *     ClickHouse refused nothing.
 *
 * The ratio stays 0.7: the rest of the limit is what ClickHouse does not
 * track, its threads' stacks and the page cache its binary runs from.
 */

const fs = require("fs");
const path = require("path");
const { REPO_ROOT, readCompose } = require("./Utils/ComposePorts");

const LOW_RAM = "docker-compose.low-ram.yml";
const RATIO_SETTING = "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO";

// The overlay's limit and ratio, and the limit it had.
const LIMIT_MIB = 1024;
const RATIO = 0.7;
const PREVIOUS_LIMIT_MIB = 768;

/*
 * The most ClickHouse tracked at rest under the overlay, and the most a
 * merge of the monitors' metrics took.
 */
const MEASURED_AT_REST_MIB = 423;
const MEASURED_BIGGEST_MERGE_MIB = 273;

describe("docker-compose.low-ram.yml's ClickHouse", () => {
  const clickhouse = readCompose(LOW_RAM).services.clickhouse;

  test("is held to 1024m, with the overlay's 0.7 ratio", () => {
    expect(clickhouse.mem_limit).toBe(`${LIMIT_MIB}m`);
    expect(clickhouse.environment[RATIO_SETTING]).toBe(
      `\${${RATIO_SETTING}:-${RATIO}}`,
    );
  });

  test("the cap that leaves holds what it used at rest and its biggest merge together, which 768m's did not", () => {
    const needed = MEASURED_AT_REST_MIB + MEASURED_BIGGEST_MERGE_MIB;

    expect(LIMIT_MIB * RATIO).toBeGreaterThan(needed);
    expect(PREVIOUS_LIMIT_MIB * RATIO).toBeLessThan(needed);
  });

  test("its comment says why, with what was measured", () => {
    const text = fs.readFileSync(path.join(REPO_ROOT, LOW_RAM), "utf8");
    const start = text.indexOf("\n  clickhouse:\n");
    const block = text.slice(start, text.indexOf("\n\n", start + 1));

    expect(start).toBeGreaterThan(-1);
    for (const fact of [
      "#12605",
      "537.6 MiB",
      "716.8 MiB",
      `${MEASURED_AT_REST_MIB} MiB`,
      `${MEASURED_BIGGEST_MERGE_MIB} MiB`,
    ]) {
      expect(block).toContain(fact);
    }
  });
});
