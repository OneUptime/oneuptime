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
 * And what a read of an Azure connection reads of each resource type: its
 * key metrics - each with its group, condition (onlyWhen), the grain the
 * catalog marks it with and the dimension it alone is split by - the
 * deprecated ones still read, and the dimension every metric of the type is
 * split by.
 *
 * And the unit AWS documents for each CloudWatch metric
 * (Types/Cloud/AwsDocumentedMetricUnits.ts), which an added metric is stored
 * with until its datapoints say its unit.
 *
 * And what a read of a Google Cloud project reads from Cloud Monitoring: every
 * metric it may ask a project for (getGcpReadMetrics), once by the name it is
 * stored under, with its aligner, unit, labels, who reports it and the
 * resource types it is listed under; each resource type's own key metrics
 * list (group, condition, reporter, in order); and each resource type's first
 * metric, the one asked of every project.
 *
 *   node Scripts/RustCodegen/GenerateCloudReadCatalog.js
 *
 * writes rust/crates/ou-domain-core/src/cloud_reads/aws_catalog.json,
 * rust/crates/ou-domain-core/src/cloud_reads/azure_catalog.json,
 * rust/crates/ou-domain-core/src/cloud_reads/gcp_catalog.json and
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

const AZURE_CATALOG_OUT = path.join(
  REPO_ROOT,
  "rust/crates/ou-domain-core/src/cloud_reads/azure_catalog.json",
);
const GCP_CATALOG_OUT = path.join(
  REPO_ROOT,
  "rust/crates/ou-domain-core/src/cloud_reads/gcp_catalog.json",
);
const STREAMED_OUT = path.join(
  REPO_ROOT,
  "rust/crates/ou-domain-core/src/cloud_streams/azure_streamed_metrics.json",
);

const keyMetrics = require(path.join(COMMON, "Types/Cloud/CloudKeyMetrics.ts"));
const documentedUnits = require(
  path.join(COMMON, "Types/Cloud/AwsDocumentedMetricUnits.ts"),
);

/*
 * The unit AWS documents for each metric of a namespace
 * (AWS_DOCUMENTED_METRIC_UNITS, #9809): what an added metric is stored with
 * until its datapoints say its unit (getAwsDocumentedMetricUnit).
 */
function writeDocumentedUnits() {
  const units = {};

  for (const [namespace, entry] of Object.entries(
    documentedUnits.AWS_DOCUMENTED_METRIC_UNITS,
  )) {
    units[namespace] = entry.units;
  }

  return units;
}

function writeCatalog() {
  return {
    defaultPeriodSeconds: keyMetrics.AWS_DEFAULT_PERIOD_SECONDS,
    documentedUnits: writeDocumentedUnits(),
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

function writeAzureCatalog() {
  return {
    maxMetricsPerResource: keyMetrics.AZURE_MAX_METRICS_PER_RESOURCE,
    keyMetricSplitTop: keyMetrics.AZURE_KEY_METRIC_SPLIT_TOP,
    maxSplitSeriesPerMetric: keyMetrics.AZURE_MAX_SPLIT_SERIES_PER_METRIC,
    types: keyMetrics.AZURE_KEY_METRICS.map((entry) => {
      return {
        type: entry.type,
        metrics: entry.metrics.map((metric) => {
          return {
            name: metric.name,
            group: metric.group,
            ...(metric.grain ? { grain: metric.grain } : {}),
            ...(metric.onlyWhen ? { onlyWhen: metric.onlyWhen } : {}),
            ...(metric.splitBy ? { splitBy: metric.splitBy } : {}),
          };
        }),
        ...(entry.retired && entry.retired.length > 0
          ? {
              retired: entry.retired.map((metric) => {
                return metric.name;
              }),
            }
          : {}),
        ...(entry.splitByDimension
          ? { splitByDimension: entry.splitByDimension }
          : {}),
      };
    }),
  };
}

function writeGcpCatalog() {
  return {
    alignmentPeriodSeconds: keyMetrics.GCP_ALIGNMENT_PERIOD_SECONDS,
    opsAgent: keyMetrics.GCP_OPS_AGENT,
    resourceTypes: keyMetrics.GCP_KEY_METRICS.map((entry) => {
      return entry.resourceType;
    }),
    probeMetrics: keyMetrics.GCP_KEY_METRICS.map((entry) => {
      return keyMetrics.getGcpStoredMetricName(entry.metrics[0]);
    }),
    types: keyMetrics.GCP_KEY_METRICS.map((entry) => {
      return {
        resourceType: entry.resourceType,
        metrics: entry.metrics.map((metric) => {
          return {
            storedName: keyMetrics.getGcpStoredMetricName(metric),
            group: metric.group,
            ...(metric.onlyWhen ? { onlyWhen: metric.onlyWhen } : {}),
            ...(metric.reportedBy ? { reportedBy: metric.reportedBy } : {}),
          };
        }),
      };
    }),
    readMetrics: keyMetrics.getGcpReadMetrics().map((metric) => {
      return {
        metricType: metric.metricType,
        aligner: metric.aligner,
        unit: metric.unit,
        group: metric.group,
        ...(metric.readAs ? { readAs: metric.readAs } : {}),
        ...(metric.metricLabels ? { metricLabels: metric.metricLabels } : {}),
        ...(metric.reportedBy ? { reportedBy: metric.reportedBy } : {}),
        storedName: metric.storedName,
        resourceTypes: metric.resourceTypes,
        ...(metric.isRetired ? { isRetired: true } : {}),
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
fs.writeFileSync(
  AZURE_CATALOG_OUT,
  `${JSON.stringify(writeAzureCatalog(), null, 1)}\n`,
);
fs.writeFileSync(
  GCP_CATALOG_OUT,
  `${JSON.stringify(writeGcpCatalog(), null, 1)}\n`,
);
fs.mkdirSync(path.dirname(STREAMED_OUT), { recursive: true });
fs.writeFileSync(
  STREAMED_OUT,
  `${JSON.stringify(writeStreamedMetrics(), null, 1)}\n`,
);

// eslint-disable-next-line no-console
console.log(
  `Wrote ${path.relative(REPO_ROOT, CATALOG_OUT)}, ${path.relative(REPO_ROOT, AZURE_CATALOG_OUT)}, ${path.relative(REPO_ROOT, GCP_CATALOG_OUT)} and ${path.relative(REPO_ROOT, STREAMED_OUT)}`,
);
