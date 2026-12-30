"use strict";

/**
 * How the bundled ClickHouse stops, the same on every deployment path (#22080).
 *
 * By default ClickHouse cancels the queries that run and then waits for their
 * connections: 5 seconds up to 26.7, 120 since 26.8. Measured with OneUptime
 * storing logs, on 26.7.38.18 and on 26.8.80.15: each stop answered the insert
 * that ran with an error, and OneUptime sent its rows again. ClickHouse drops
 * them when it had stored them; with several shards, not where it had stored
 * them together with another server's. And 120 seconds is twice what Docker
 * gives the container before it kills it.
 *
 * Held here: each path lets the queries that run end, and waits for them for
 * three quarters of the time the container has. The chart computes it from
 * the pod's grace period: its tests are
 * HelmChart/Public/oneuptime/tests/clickhouse-shutdown_test.yaml. That each
 * file is mounted, ClickhouseSystemLogTtl.test.js holds for all of config.d.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const { parseXml, childText } = require("./Utils/Xml.js");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const DROP_IN = "Clickhouse/config.d/shutdown.xml";

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

// "60s", "1m" or "1m30s", as Compose writes a duration, in seconds.
function secondsOf(duration) {
  const match = /^(?:(\d+)m)?(?:(\d+)s)?$/.exec(duration);

  expect(duration).toMatch(/^(?=\d)(\d+m)?(\d+s)?$/);

  return Number(match[1] || 0) * 60 + Number(match[2] || 0);
}

function stopOf(root) {
  expect(root.name).toBe("clickhouse");

  return {
    waitSeconds: Number(childText(root, "shutdown_wait_unfinished")),
    letsQueriesEnd: childText(root, "shutdown_wait_unfinished_queries"),
  };
}

describe("the bundled ClickHouse lets the queries that run end before it stops", () => {
  test("on Docker Compose, for three quarters of its stop_grace_period", () => {
    const { clickhouse } = yaml.load(read("docker-compose.base.yml")).services;

    expect(stopOf(parseXml(read(DROP_IN), DROP_IN))).toEqual({
      waitSeconds: (secondsOf(clickhouse.stop_grace_period) * 3) / 4,
      letsQueriesEnd: "1",
    });
  });

  test("in the quickstart, for three quarters of its own", () => {
    const quickstart = yaml.load(read("compose.quickstart.yml"));
    const { clickhouse } = quickstart.services;
    const mounted = clickhouse.configs.find((config) => {
      return (
        config.target ===
        `/etc/clickhouse-server/config.d/${path.basename(DROP_IN)}`
      );
    });

    expect(
      stopOf(
        parseXml(
          quickstart.configs[mounted.source].content,
          `compose.quickstart.yml:${mounted.source}`,
        ),
      ),
    ).toEqual({
      waitSeconds: (secondsOf(clickhouse.stop_grace_period) * 3) / 4,
      letsQueriesEnd: "1",
    });
  });

  test("no overlay gives ClickHouse less time to stop than docker-compose.base.yml", () => {
    const given = (file) => {
      return ((yaml.load(read(file)).services || {}).clickhouse || {})
        .stop_grace_period;
    };
    const base = secondsOf(given("docker-compose.base.yml"));
    const overlays = fs.readdirSync(REPO_ROOT).filter((name) => {
      return (
        /^docker-compose\..+\.yml$/.test(name) &&
        name !== "docker-compose.base.yml" &&
        given(name) !== undefined
      );
    });

    // docker-compose.scale.yml sets one of its own.
    expect(overlays).toContain("docker-compose.scale.yml");

    for (const overlay of overlays) {
      expect({
        overlay,
        enough: secondsOf(given(overlay)) >= base,
      }).toEqual({ overlay, enough: true });
    }
  });

  test("the chart's file is read before clickhouse.configuration, whose values win", () => {
    // ClickHouse merges the files of config.d in the order of their names.
    const names = [
      ...read(
        "HelmChart/Public/oneuptime/templates/clickhouse-statefulset.yaml",
      ).matchAll(
        /mountPath: \/etc\/clickhouse-server\/config\.d\/(\S+\.xml)\n/g,
      ),
    ].map((match) => {
      return match[1];
    });

    expect(names).toEqual(expect.arrayContaining(["custom.xml"]));
    expect([...names].sort()[0]).toBe("00-shutdown.xml");
  });
});
