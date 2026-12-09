import { describe, expect, test } from "@jest/globals";
import { InstrumentType } from "@opentelemetry/sdk-metrics";
import path from "path";
import {
  lastJsonLine,
  runTranspileOnlyNode,
} from "../../../Helpers/TranspileOnlyNode";
import {
  describeServeFailure,
  METRIC_CARDINALITY_LIMIT,
  NOT_SERVED_WITH_TELEMETRY_OFF,
  OneUptimePrometheusExporter,
  PROMETHEUS_METRICS_PATH,
  PROMETHEUS_PORT_SETTING,
  readPrometheusPort,
} from "../../../../Server/Utils/Telemetry/PrometheusMetricsEndpoint";

/*
 * OneUptime's own metrics for a Prometheus to scrape (issue #12831):
 * OPENTELEMETRY_PROMETHEUS_PORT (metrics.prometheus.port in the Helm chart)
 * has Telemetry.init serve them in Prometheus's text format, beside the OTLP
 * export or without it. They could leave a process only by OTLP push, and
 * only with an endpoint and a header set.
 *
 * The end-to-end cases run the real Telemetry.init in a fresh Node, loaded
 * as production's ts-node loads it (Tests/Helpers/TranspileOnlyNode: no
 * jest, no mocks), and scrape it over HTTP as Prometheus does.
 */

const COMMON_DIRECTORY: string = path.resolve(__dirname, "../../../..");

const moduleAt: (...parts: Array<string>) => string = (
  ...parts: Array<string>
): string => {
  return path.join(COMMON_DIRECTORY, "Server", ...parts);
};

const ALL_INSTRUMENT_TYPES: Array<InstrumentType> = [
  InstrumentType.COUNTER,
  InstrumentType.GAUGE,
  InstrumentType.HISTOGRAM,
  InstrumentType.UP_DOWN_COUNTER,
  InstrumentType.OBSERVABLE_COUNTER,
  InstrumentType.OBSERVABLE_GAUGE,
  InstrumentType.OBSERVABLE_UP_DOWN_COUNTER,
];

describe("OPENTELEMETRY_PROMETHEUS_PORT, as Telemetry.init reads it", () => {
  test("empty, blank or unset serves nothing and says nothing", () => {
    for (const setting of [undefined, "", "   "]) {
      expect(readPrometheusPort(setting)).toEqual({
        port: null,
        problem: null,
      });
    }
  });

  test("a port from 1 to 65535 serves the metrics on it", () => {
    expect(readPrometheusPort("9464")).toEqual({ port: 9464, problem: null });
    expect(readPrometheusPort(" 1 ")).toEqual({ port: 1, problem: null });
    expect(readPrometheusPort("65535")).toEqual({
      port: 65535,
      problem: null,
    });
  });

  test("anything else serves nothing, and says why and what to set", () => {
    for (const setting of [
      "0",
      "65536",
      "-1",
      "9464.5",
      "0x24e8",
      "1e3",
      "abc",
      "9464 9465",
      "100000",
    ]) {
      const read: ReturnType<typeof readPrometheusPort> =
        readPrometheusPort(setting);

      expect(read.port).toBeNull();
      expect(read.problem).toBe(
        "OPENTELEMETRY_PROMETHEUS_PORT (metrics.prometheus.port in the Helm chart) is not a port from 1 to 65535, so OneUptime serves no Prometheus metrics. Set a free port, such as 9464, or leave it empty.",
      );
    }
  });
});

describe("the line for a port the metrics cannot be served on", () => {
  test("names the port, the reason by the error's code, and what to do", () => {
    expect(describeServeFailure(9464, { code: "EADDRINUSE" })).toBe(
      "OPENTELEMETRY_PROMETHEUS_PORT (metrics.prometheus.port in the Helm chart): OneUptime serves no Prometheus metrics on port 9464: another process already listens on it. Set a free port.",
    );
    expect(describeServeFailure(80, { code: "EACCES" })).toBe(
      "OPENTELEMETRY_PROMETHEUS_PORT (metrics.prometheus.port in the Helm chart): OneUptime serves no Prometheus metrics on port 80: it is not allowed to listen on it. Set a free port.",
    );
    expect(describeServeFailure(9464, { code: "EADDRNOTAVAIL" })).toContain(
      "on port 9464: it cannot listen on it (EADDRNOTAVAIL). Set a free port.",
    );
  });

  test("holds nothing else an error says", () => {
    const error: Error & { code?: string } = new Error(
      "listen EADDRINUSE: address already in use :::9464 secret=hunter2",
    );
    error.code = "not a code; secret=hunter2";

    const line: string = describeServeFailure(9464, error);

    expect(line).not.toContain("hunter2");
    expect(line).toContain("on port 9464: it cannot listen on it. Set");
    expect(describeServeFailure(9464, undefined)).toContain(
      "it cannot listen on it.",
    );
  });
});

describe("the Prometheus reader", () => {
  test("keeps as many series per instrument as the OTLP reader does, 5,000, not the SDK's 2,000", () => {
    const reader: OneUptimePrometheusExporter = new OneUptimePrometheusExporter(
      { preventServerStart: true },
    );

    expect(METRIC_CARDINALITY_LIMIT).toBe(5_000);

    for (const instrumentType of ALL_INSTRUMENT_TYPES) {
      expect(reader.selectCardinalityLimit(instrumentType)).toBe(5_000);
    }
  });

  test("the line for a port set where OneUptime's own telemetry is off says how to turn it on", () => {
    expect(NOT_SERVED_WITH_TELEMETRY_OFF).toBe(
      "OPENTELEMETRY_PROMETHEUS_PORT is set, but OneUptime's own telemetry is turned off in this service (DISABLE_TELEMETRY is true), so it serves no Prometheus metrics. In Docker Compose, set DISABLE_TELEMETRY_FOR_APP (or DISABLE_TELEMETRY_FOR_PROBE for a probe) to false; in the Helm chart, the workload's disableTelemetryCollection.",
    );
    expect(PROMETHEUS_PORT_SETTING).toBe("OPENTELEMETRY_PROMETHEUS_PORT");
    expect(PROMETHEUS_METRICS_PATH).toBe("/metrics");
  });
});

interface Answer {
  status: number;
  contentType?: string;
  body?: string;
  error?: string;
}

interface Report {
  scrape: Answer;
  otherPath: Answer;
  metricsEnabled: boolean;
  otlpReaderLimits: Array<number> | null;
  prometheusReaderLimits: Array<number> | null;
  // Servers Telemetry.init tried to start, and those of them that listen.
  listenCalls: number;
  serversStarted: number;
  collectorPaths: Array<string>;
  logged: Array<string>;
}

/*
 * Runs Telemetry.init with these settings in a fresh Node. Before it, the
 * script sets OPENTELEMETRY_PROMETHEUS_PORT to a free port when `port` is
 * "free", or to one another server holds when it is "taken"; with `otlp` it
 * starts a collector of its own, which asks for no header, and points
 * OneUptime's OTLP export at it. It records a worker job and answers one
 * request through the HTTP metrics middleware, as the app does, scrapes
 * /metrics and another path, shuts Telemetry down as a pod does, and
 * reports it all, with every line OneUptime logged at WARN or above.
 */
const runTelemetry: (data: {
  port?: "free" | "taken" | string;
  otlp?: boolean;
  disableTelemetry?: boolean;
}) => Report = (data: {
  port?: "free" | "taken" | string;
  otlp?: boolean;
  disableTelemetry?: boolean;
}): Report => {
  const script: string = `
    const http = require("http");
    const net = require("net");

    const logged = [];

    for (const level of ["error", "warn"]) {
      console[level] = (...parts) => {
        logged.push(parts.map(String).join(" "));
      };
    }

    const listen = (server) => {
      return new Promise((resolve) => {
        server.listen(0, () => {
          resolve(server.address().port);
        });
      });
    };

    /*
     * Every server this process starts. The exporter's does not keep the
     * process alive (unref), so Node's own lists of active handles leave it
     * out.
     */
    const started = [];
    const listenAsNodeDoes = net.Server.prototype.listen;
    net.Server.prototype.listen = function (...args) {
      started.push(this);
      return listenAsNodeDoes.apply(this, args);
    };

    const get = (port, path) => {
      return new Promise((resolve) => {
        http
          .get({ host: "127.0.0.1", port: port, path: path }, (response) => {
            let body = "";
            response.setEncoding("utf8");
            response.on("data", (chunk) => {
              body += chunk;
            });
            response.on("end", () => {
              resolve({
                status: response.statusCode,
                contentType: response.headers["content-type"],
                body: body,
              });
            });
          })
          .on("error", (error) => {
            resolve({ status: 0, error: error.code });
          });
      });
    };

    const wait = (ms) => {
      return new Promise((resolve) => {
        setTimeout(resolve, ms);
      });
    };

    (async () => {
      for (const name of Object.keys(process.env)) {
        if (name.startsWith("OTEL_") || name.startsWith("OPENTELEMETRY_")) {
          delete process.env[name];
        }
      }

      delete process.env.DISABLE_TELEMETRY;
      process.env.LOG_LEVEL = "DEBUG";

      if (${JSON.stringify(Boolean(data.disableTelemetry))}) {
        process.env.DISABLE_TELEMETRY = "true";
      }

      const collectorPaths = [];
      let collector = null;

      if (${JSON.stringify(Boolean(data.otlp))}) {
        collector = http.createServer((request, response) => {
          request.on("data", () => {});
          request.on("end", () => {
            collectorPaths.push(request.url);
            response.writeHead(200, { "content-type": "application/x-protobuf" });
            response.end("");
          });
        });
        process.env.OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT =
          "http://127.0.0.1:" + (await listen(collector));
        process.env.OPENTELEMETRY_EXPORTER_OTLP_HEADERS = "none";
      }

      const port = ${JSON.stringify(data.port || "")};
      let blocker = null;
      let prometheusPort = 0;

      if (port === "free") {
        const free = net.createServer();
        prometheusPort = await listen(free);
        await new Promise((resolve) => {
          free.close(resolve);
        });
        process.env.OPENTELEMETRY_PROMETHEUS_PORT = String(prometheusPort);
      } else if (port === "taken") {
        // Another process's server, on every address, as the exporter's is.
        blocker = http.createServer((request, response) => {
          response.writeHead(418);
          response.end("another process");
        });
        prometheusPort = await listen(blocker);
        process.env.OPENTELEMETRY_PROMETHEUS_PORT = String(prometheusPort);
      } else if (port) {
        process.env.OPENTELEMETRY_PROMETHEUS_PORT = port;
      }

      const Telemetry = require(${JSON.stringify(moduleAt("Utils", "Telemetry.ts"))}).default;
      const AppMetrics = require(${JSON.stringify(moduleAt("Utils", "Telemetry", "AppMetrics.ts"))}).default;
      const HttpMetricsMiddleware = require(${JSON.stringify(moduleAt("Middleware", "HttpMetricsMiddleware.ts"))}).default;
      const express = require("express");

      const serversBefore = started.length;

      Telemetry.init({ serviceName: "prometheus-endpoint" });

      // The exporter starts listening, or fails to, a moment later.
      await wait(500);

      const listenCalls = started.length - serversBefore;
      const serversStarted = started.slice(serversBefore).filter((server) => {
        return server.listening;
      }).length;

      const app = express();
      app.use(HttpMetricsMiddleware);
      app.get("/status/ready", (request, response) => {
        response.send("ready");
      });
      const appServer = http.createServer(app);
      const appPort = await listen(appServer);

      await get(appPort, "/status/ready");

      AppMetrics.getWorkerJobCounter().add(1, {
        "messaging.system": "bullmq",
        "messaging.destination.name": "WorkerCritical",
        "messaging.operation.name": "on-call-escalation",
        outcome: "success",
      });

      const scrape = prometheusPort
        ? await get(prometheusPort, "/metrics")
        : { status: 0, error: "no port" };
      const otherPath = prometheusPort
        ? await get(prometheusPort, "/")
        : { status: 0, error: "no port" };

      const limitsOf = (reader) => {
        if (!reader) {
          return null;
        }
        return ${JSON.stringify(ALL_INSTRUMENT_TYPES)}.map((type) => {
          return reader.selectCardinalityLimit(type);
        });
      };

      const report = {
        scrape: scrape,
        otherPath: otherPath,
        metricsEnabled: Telemetry.isMetricsEnabled(),
        otlpReaderLimits: limitsOf(Telemetry.metricReader),
        prometheusReaderLimits: limitsOf(Telemetry.prometheusReader),
        listenCalls: listenCalls,
        serversStarted: serversStarted,
        collectorPaths: collectorPaths,
        logged: logged,
      };

      await Telemetry.shutdown();

      appServer.close();
      if (blocker) {
        blocker.close();
      }
      if (collector) {
        collector.closeAllConnections();
        collector.close();
      }

      process.stdout.write(JSON.stringify(report) + "\\n");
      process.exit(0);
    })();
  `;

  return lastJsonLine<Report>(
    runTranspileOnlyNode(script, { cwd: COMMON_DIRECTORY }),
  );
};

// The log line: a time, the level, and the line itself.
const expectOneLoggedLine: (logged: Array<string>, line: string) => void = (
  logged: Array<string>,
  line: string,
): void => {
  expect(logged).toHaveLength(1);
  expect(logged[0]).toMatch(/^\S+ WARN /);
  expect(logged[0]?.endsWith(` ${line}`)).toBe(true);
};

describe("OneUptime's own metrics, scraped as Prometheus scrapes them", () => {
  test("with the port set and no OTLP endpoint, /metrics answers Prometheus text holding worker_job_count and http_server_request_duration", () => {
    const report: Report = runTelemetry({ port: "free" });

    expect(report.scrape.status).toBe(200);
    expect(report.scrape.contentType).toMatch(/^text\/plain/);

    const body: string = report.scrape.body || "";

    expect(body).toContain("# TYPE worker_job_count_total counter\n");
    expect(body).toContain(
      'worker_job_count_total{messaging_system="bullmq",messaging_destination_name="WorkerCritical",messaging_operation_name="on-call-escalation",outcome="success"} 1\n',
    );
    expect(body).toContain("# TYPE http_server_request_duration histogram\n");
    expect(body).toContain(
      'http_server_request_duration_bucket{http_request_method="GET",http_route="/status/ready",http_response_status_code="200",status_class="2xx",le="+Inf"} 1\n',
    );
    expect(body).toContain(
      'http_server_request_count_total{http_request_method="GET",http_route="/status/ready",http_response_status_code="200",status_class="2xx"} 1\n',
    );
    // The process's own, which Telemetry.init records.
    expect(body).toMatch(
      /\nprocess_runtime_nodejs_eventloop_lag\{quantile="p99"\} [0-9.e+-]+\n/,
    );
    // Who said it, once, rather than on every series.
    expect(body).toMatch(
      /\ntarget_info\{[^}]*service_name="prometheus-endpoint"/,
    );
    expect(body).not.toContain("otel_scope_name");

    // Every other path is no endpoint.
    expect(report.otherPath.status).toBe(404);

    /*
     * Metrics are recorded for this reader alone: recording that checks
     * isMetricsEnabled, such as cron run metrics, goes on.
     */
    expect(report.metricsEnabled).toBe(true);
    expect(report.otlpReaderLimits).toBeNull();
    expect(report.prometheusReaderLimits).toEqual(
      ALL_INSTRUMENT_TYPES.map((): number => {
        return 5_000;
      }),
    );
    expect(report.serversStarted).toBe(1);
    expect(report.logged).toEqual([]);
  }, 300000);

  test("with an OTLP endpoint too, both get every metric, each keeping 5,000 series per instrument", () => {
    const report: Report = runTelemetry({ port: "free", otlp: true });

    expect(report.scrape.status).toBe(200);
    expect(report.scrape.body).toContain("worker_job_count_total{");
    expect(report.collectorPaths).toContain("/v1/metrics");

    const limits: Array<number> = ALL_INSTRUMENT_TYPES.map((): number => {
      return 5_000;
    });

    expect(report.otlpReaderLimits).toEqual(limits);
    expect(report.prometheusReaderLimits).toEqual(limits);
    expect(report.logged).toEqual([]);
  }, 300000);

  test("without the port, nothing listens, and the OTLP export is what it was", () => {
    const report: Report = runTelemetry({ otlp: true });

    expect(report.listenCalls).toBe(0);
    expect(report.prometheusReaderLimits).toBeNull();
    expect(report.metricsEnabled).toBe(true);
    expect(report.otlpReaderLimits).toEqual(
      ALL_INSTRUMENT_TYPES.map((): number => {
        return 5_000;
      }),
    );
    expect(report.collectorPaths).toContain("/v1/metrics");
    expect(report.logged).toEqual([]);
  }, 300000);

  test("without the port or an OTLP endpoint, nothing listens and no metric is recorded, as before", () => {
    const report: Report = runTelemetry({});

    expect(report.listenCalls).toBe(0);
    expect(report.metricsEnabled).toBe(false);
    expect(report.logged).toEqual([]);
  }, 300000);

  test("a port another process holds is told, once, and OneUptime carries on", () => {
    const report: Report = runTelemetry({ port: "taken" });

    // It tried, and does not listen.
    expect(report.listenCalls).toBe(1);
    expect(report.serversStarted).toBe(0);
    // The other process still answers on it.
    expect(report.scrape.status).toBe(418);
    expect(report.logged).toHaveLength(1);
    expect(report.logged[0]).toMatch(/^\S+ WARN /);
    expect(report.logged[0]).toMatch(
      / OPENTELEMETRY_PROMETHEUS_PORT \(metrics\.prometheus\.port in the Helm chart\): OneUptime serves no Prometheus metrics on port [0-9]+: another process already listens on it\. Set a free port\.$/,
    );
  }, 300000);

  test("a setting that is no port is told, and nothing listens", () => {
    const report: Report = runTelemetry({ port: "metrics" });

    expect(report.listenCalls).toBe(0);
    expectOneLoggedLine(
      report.logged,
      readPrometheusPort("metrics").problem as string,
    );
  }, 300000);

  test("with OneUptime's own telemetry turned off, the port is told to be of no use, and nothing listens", () => {
    const report: Report = runTelemetry({
      port: "free",
      disableTelemetry: true,
    });

    expect(report.listenCalls).toBe(0);
    expect(report.scrape.status).toBe(0);
    expect(report.metricsEnabled).toBe(false);
    expectOneLoggedLine(report.logged, NOT_SERVED_WITH_TELEMETRY_OFF);
  }, 300000);
});
