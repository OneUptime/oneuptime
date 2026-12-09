import { describe, expect, test } from "@jest/globals";
import path from "path";
import {
  lastJsonLine,
  runTranspileOnlyNode,
} from "../../../Helpers/TranspileOnlyNode";
import { NOTHING_EXPORTED_WITHOUT_A_HEADER } from "../../../../Server/Utils/Telemetry/OtlpExporterHeaders";

/*
 * OPENTELEMETRY_EXPORTER_OTLP_HEADERS=none (issue #12834), end to end: an
 * OpenTelemetry Collector in the cluster, the Datadog Agent's OTLP receiver
 * and Prometheus's take no header, and without one OneUptime exported none
 * of its own traces, metrics or logs.
 *
 * A fresh Node loads Telemetry.ts as production's ts-node does
 * (Tests/Helpers/TranspileOnlyNode: no jest, no mocks, the real OTLP
 * exporters) and points it at a collector of the test's own that asks for
 * no header. It records a span, a metric point and a log record, shuts
 * Telemetry down as a pod does, and reports what reached the collector and
 * every line OneUptime logged at WARN or above.
 */

const COMMON_DIRECTORY: string = path.resolve(__dirname, "../../../..");

const TELEMETRY_MODULE: string = path.join(
  COMMON_DIRECTORY,
  "Server",
  "Utils",
  "Telemetry.ts",
);

interface ExportRequest {
  path: string;
  headerNames: Array<string>;
  bytes: number;
}

interface ExportReport {
  requests: Array<ExportRequest>;
  logged: Array<string>;
}

const exportTo: (headers: string) => ExportReport = (
  headers: string,
): ExportReport => {
  const script: string = `
    const http = require("http");

    const requests = [];
    const logged = [];

    for (const level of ["error", "warn"]) {
      console[level] = (...parts) => {
        logged.push(parts.map(String).join(" "));
      };
    }

    // A collector that asks for no header and takes every export.
    const collector = http.createServer((request, response) => {
      let bytes = 0;
      request.on("data", (chunk) => {
        bytes += chunk.length;
      });
      request.on("end", () => {
        requests.push({
          path: request.url,
          headerNames: Object.keys(request.headers),
          bytes: bytes,
        });
        const json = String(request.headers["content-type"]).includes("json");
        response.writeHead(200, {
          "content-type": json ? "application/json" : "application/x-protobuf",
        });
        response.end(json ? "{}" : "");
      });
    });

    collector.listen(0, "127.0.0.1", async () => {
      for (const name of Object.keys(process.env)) {
        if (name.startsWith("OTEL_")) {
          delete process.env[name];
        }
      }

      delete process.env.DISABLE_TELEMETRY;
      process.env.LOG_LEVEL = "DEBUG";
      process.env.OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT =
        "http://127.0.0.1:" + collector.address().port;
      process.env.OPENTELEMETRY_EXPORTER_OTLP_HEADERS = ${JSON.stringify(headers)};

      const Telemetry = require(${JSON.stringify(TELEMETRY_MODULE)}).default;

      Telemetry.init({ serviceName: "otlp-without-headers" });

      Telemetry.getTracer().startSpan("exported without a header").end();
      Telemetry.getCounter({
        name: "otlp.without.headers.count",
        description: "Exported without a header",
      }).add(1);
      const otelLogger = Telemetry.getLogger();
      if (otelLogger) {
        otelLogger.emit({ body: "exported without a header", severityNumber: 9 });
      }

      await Telemetry.shutdown();

      collector.closeAllConnections();
      collector.close();

      process.stdout.write(JSON.stringify({ requests, logged }) + "\\n");
      process.exit(0);
    });
  `;

  return lastJsonLine<ExportReport>(
    runTranspileOnlyNode(script, { cwd: COMMON_DIRECTORY }),
  );
};

const pathsOf: (report: ExportReport) => Array<string> = (
  report: ExportReport,
): Array<string> => {
  return report.requests
    .map((request: ExportRequest): string => {
      return request.path;
    })
    .sort();
};

describe("OneUptime's own telemetry, exported to a collector that asks for no header", () => {
  test("with headers set to none, traces, metrics and logs reach it without a header, and nothing is logged", () => {
    const report: ExportReport = exportTo("none");

    expect(pathsOf(report)).toEqual(["/v1/logs", "/v1/metrics", "/v1/traces"]);

    for (const request of report.requests) {
      expect(request.bytes).toBeGreaterThan(0);
      expect(request.headerNames).not.toContain("authorization");
      expect(request.headerNames).not.toContain("x-oneuptime-token");
    }

    expect(report.logged).toEqual([]);
  }, 300000);

  test("with no header at all, nothing reaches it, and the line offers none", () => {
    const report: ExportReport = exportTo("");

    expect(report.requests).toEqual([]);
    expect(report.logged).toHaveLength(1);
    // The log line: a time, the level, and the line itself.
    expect(report.logged[0]).toMatch(/^\S+ WARN /);
    expect(
      report.logged[0]?.endsWith(` ${NOTHING_EXPORTED_WITHOUT_A_HEADER}`),
    ).toBe(true);
    expect(report.logged[0]).toContain(
      "For a collector that needs no header, set OPENTELEMETRY_EXPORTER_OTLP_HEADERS to none.",
    );
  }, 300000);
});
