#!/usr/bin/env node
"use strict";

/*
 * Writes down, for the Rust server, what a cloud connection's read of an AWS
 * account reads (#14927): the key metrics of each CloudWatch namespace
 * (Types/Cloud/CloudKeyMetrics.ts), as the Dashboard and Node's read held
 * them - each metric's statistic, unit, period and the series it is read
 * from, and which metrics a sweep asks for. The Dashboard keeps reading the
 * TypeScript catalog; the server's read reads this. Which resource a series
 * is about is the metrics ingest's own resolver's to say
 * (ou_telemetry::discovery::cloud_monitored).
 *
 * It also writes down which key metrics of each Azure resource type an Azure
 * stream writes in place of the read (#14928, isAzureStreamedKeyMetric):
 * those a diagnostic setting exports, of a type the read does not split by
 * a dimension, and not split alone.
 *
 *   node Scripts/RustCodegen/GenerateCloudReadCatalog.js
 *
 * writes rust/crates/ou-domain-core/src/cloud_reads/aws_catalog.json and
 * rust/crates/ou-domain-core/src/cloud_streams/azure_streamed_metrics.json.
 *
 * Run it after changing the TypeScript catalog.
 */

const fs = require("fs");
const Module = require("module");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "../..");
const COMMON = path.join(REPO_ROOT, "packages/Common");
const CATALOG_OUT = path.join(
  REPO_ROOT,
  "rust/crates/ou-domain-core/src/cloud_reads/aws_catalog.json",
);

Module._extensions[".ts"] = (module, filename) => {
  const compiled = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      esModuleInterop: true,
    },
    fileName: filename,
  }).outputText;

  module._compile(compiled, filename);
};

const STREAMED_OUT = path.join(
  REPO_ROOT,
  "rust/crates/ou-domain-core/src/cloud_streams/azure_streamed_metrics.json",
);

const keyMetrics = require(path.join(COMMON, "Types/Cloud/CloudKeyMetrics.ts"));

function writeCatalog() {
  return {
    defaultPeriodSeconds: keyMetrics.AWS_DEFAULT_PERIOD_SECONDS,
    keyMetrics: keyMetrics.AWS_KEY_METRICS.map((namespace) => {
      return {
        namespace: namespace.namespace,
        ...(namespace.onlyRegion ? { onlyRegion: namespace.onlyRegion } : {}),
        ...(namespace.isListedWhenQuiet ? { isListedWhenQuiet: true } : {}),
        ...(namespace.probeMetricNames
          ? { probeMetricNames: namespace.probeMetricNames }
          : {}),
        metrics: namespace.metrics.map((metric) => {
          return {
            metricName: metric.metricName,
            statistic: metric.statistic,
            unit: metric.unit,
            group: metric.group,
            periodSeconds: metric.periodSeconds,
            streamedSince: metric.streamedSince,
            ...(metric.onlyDimensionValues
              ? { onlyDimensionValues: metric.onlyDimensionValues }
              : {}),
            ...(metric.onlyWhen ? { onlyWhen: metric.onlyWhen } : {}),
            ...(metric.onlyTypes ? { onlyTypes: metric.onlyTypes } : {}),
          };
        }),
      };
    }),
  };
}

function writeStreamedMetrics() {
  return keyMetrics.AZURE_KEY_METRICS.map((entry) => {
    return {
      type: entry.type,
      streamed: entry.metrics
        .map((metric) => {
          return metric.name;
        })
        .filter((name) => {
          return keyMetrics.isAzureStreamedKeyMetric(entry.type, name);
        }),
    };
  }).filter((entry) => {
    return entry.streamed.length > 0;
  });
}

fs.mkdirSync(path.dirname(CATALOG_OUT), { recursive: true });
fs.writeFileSync(CATALOG_OUT, `${JSON.stringify(writeCatalog(), null, 1)}\n`);
fs.mkdirSync(path.dirname(STREAMED_OUT), { recursive: true });
fs.writeFileSync(
  STREAMED_OUT,
  `${JSON.stringify(writeStreamedMetrics(), null, 1)}\n`,
);

// eslint-disable-next-line no-console
console.log(
  `Wrote ${path.relative(REPO_ROOT, CATALOG_OUT)} and ${path.relative(REPO_ROOT, STREAMED_OUT)}`,
);
