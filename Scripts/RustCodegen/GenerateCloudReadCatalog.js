#!/usr/bin/env node
"use strict";

/*
 * Writes down, for the Rust server, what a cloud connection's read of an AWS
 * account reads and how it files what it reads (#14927): the key metrics of
 * each CloudWatch namespace (Types/Cloud/CloudKeyMetrics.ts), and the rules
 * that say which resource a CloudWatch series is about
 * (Types/Cloud/CloudResourceCatalog.ts), as the Dashboard and Node's read
 * held them. The Dashboard keeps reading the TypeScript catalogs; the
 * server's read reads these.
 *
 *   node Scripts/RustCodegen/GenerateCloudReadCatalog.js
 *
 * writes
 *   rust/crates/ou-domain-core/src/cloud_reads/aws_catalog.json
 *     the key metrics, and the resource rules: a rule's name and ARN as a
 *     template of its dimensions, or "custom" where the TypeScript does more
 *     than put values in place (the Rust port spells those out);
 *   rust/crates/ou-domain-core/tests/fixtures/aws_cloudwatch_resources.json
 *     series of every rule with the resource the TypeScript resolver files
 *     each under (resolveCloudMonitoredResource), its row identifier and its
 *     name candidates, which a Rust test holds the server to.
 *
 * Run it after changing either TypeScript catalog.
 */

const fs = require("fs");
const Module = require("module");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "../..");
const COMMON = path.join(REPO_ROOT, "packages/Common");
const CRATE = path.join(REPO_ROOT, "rust/crates/ou-domain-core");
const CATALOG_OUT = path.join(CRATE, "src/cloud_reads/aws_catalog.json");
const FIXTURES_OUT = path.join(
  CRATE,
  "tests/fixtures/aws_cloudwatch_resources.json",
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

const keyMetrics = require(path.join(COMMON, "Types/Cloud/CloudKeyMetrics.ts"));
const catalog = require(
  path.join(COMMON, "Types/Cloud/CloudResourceCatalog.ts"),
);
const monitored = require(
  path.join(COMMON, "Types/Cloud/CloudMonitoredResource.ts"),
);

// What a template's placeholders stand for, marked so no real value is mistaken for one.
const MARK = "\u0001";

function placeholder(name) {
  return `${MARK}${name}${MARK}`;
}

// "{partition}", "{region}", "{account}", "{dim:InstanceId}": a template's own spelling.
function toTemplate(text) {
  if (text.includes("{") || text.includes("}")) {
    throw new Error(`A template would hold a brace: ${text}`);
  }

  return text.split(MARK).reduce((template, part, index) => {
    return index % 2 === 1 ? `${template}{${part}}` : `${template}${part}`;
  }, "");
}

function fillTemplate(template, values) {
  return template.replace(/\{([^}]+)\}/g, (_, name) => {
    return values[name] === undefined ? "" : values[name];
  });
}

/*
 * Values a dimension of each name holds in CloudWatch, for the series the
 * fixtures read: the shapes a rule's name or ARN takes apart. Others get a
 * name of their own.
 */
const SAMPLE_DIMENSIONS = {
  LoadBalancer: "app/checkout/50dc6c495c0c9188",
  TargetGroup: "targetgroup/web/73e2d6bc24d8a067",
  StateMachineArn: "arn:aws:states:eu-west-1:210987654321:stateMachine:Orders",
  ActivityArn: "arn:aws:states:eu-west-1:210987654321:activity:Approve",
  CertificateArn:
    "arn:aws:acm:eu-west-1:210987654321:certificate/0a1b2c3d-4e5f-6a7b-8c9d-0e1f2a3b4c5d",
  EndpointName: "Fraud-Model",
  ApiId: "a1b2c3d4e5",
  Rule: "ALL",
  JobRunId: "ALL",
  ClientId: "210987654321",
  DistributionId: "E2QWRUHAPOMQZL",
  Region: "Global",
  Accelerator: "1234abcd-abcd-1234-abcd-1234abcdefgh",
  Bucket: "uploads",
  BucketName: "uploads",
  StorageType: "StandardStorage",
  FilterId: "EntireBucket",
};

function sampleValue(name) {
  return SAMPLE_DIMENSIONS[name] || `sample-${name.toLowerCase()}`;
}

// A dimensions object that answers every name with its placeholder, and says which were asked.
function markedDimensions(asked) {
  return new Proxy(
    {},
    {
      get(_target, key) {
        if (typeof key !== "string") {
          return undefined;
        }
        asked.add(key);
        return placeholder(`dim:${key}`);
      },
    },
  );
}

/*
 * A rule's ARN: a template of its parts when the TypeScript only puts values
 * in place - checked against what it answers for real values - with the
 * dimensions it needs (an empty one makes it answer none); else custom.
 */
function arnOf(rule) {
  if (!rule.getArn) {
    return null;
  }

  const asked = new Set();
  const marked = rule.getArn({
    partition: placeholder("partition"),
    region: placeholder("region"),
    accountId: placeholder("account"),
    dimensions: markedDimensions(asked),
  });

  if (typeof marked !== "string") {
    return { custom: true };
  }

  const template = toTemplate(marked);
  const needs = [];

  for (const name of asked) {
    const values = {};
    for (const other of asked) {
      values[other] = other === name ? "" : sampleValue(other);
    }
    const answer = rule.getArn({
      partition: "aws",
      region: "eu-west-1",
      accountId: "210987654321",
      dimensions: values,
    });
    if (answer === null) {
      needs.push(name);
    }
  }

  const sample = {};
  for (const name of asked) {
    sample[name] = sampleValue(name);
  }
  const real = rule.getArn({
    partition: "aws",
    region: "eu-west-1",
    accountId: "210987654321",
    dimensions: sample,
  });
  const filled = fillTemplate(template, {
    partition: "aws",
    region: "eu-west-1",
    account: "210987654321",
    ...Object.fromEntries(
      Object.entries(sample).map(([name, value]) => {
        return [`dim:${name}`, value];
      }),
    ),
  });

  if (real !== filled) {
    return { custom: true };
  }

  return { template, needs: needs.sort() };
}

// A rule's name, the same way: a template, else custom.
function nameOf(rule) {
  if (!rule.getName) {
    return null;
  }

  const asked = new Set();
  const marked = rule.getName(markedDimensions(asked));
  const template = toTemplate(marked);
  const sample = {};

  for (const name of asked) {
    sample[name] = sampleValue(name);
  }

  const filled = fillTemplate(
    template,
    Object.fromEntries(
      Object.entries(sample).map(([name, value]) => {
        return [`dim:${name}`, value];
      }),
    ),
  );

  return rule.getName(sample) === filled ? { template } : { custom: true };
}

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
    resourceRules: catalog.AWS_CLOUDWATCH_RESOURCE_RULES.map((rule) => {
      const name = nameOf(rule);
      const arn = arnOf(rule);

      return {
        namespace: rule.namespace,
        type: rule.type,
        identityDimensions: rule.identityDimensions,
        ...(rule.excludedDimensions
          ? { excludedDimensions: rule.excludedDimensions }
          : {}),
        ...(rule.requiredDimensionValues
          ? { requiredDimensionValues: rule.requiredDimensionValues }
          : {}),
        ...(rule.arnScope ? { arnScope: rule.arnScope } : {}),
        ...(name ? { name } : {}),
        ...(arn ? { arn } : {}),
      };
    }),
  };
}

// The stored attributes of one series of `namespace`, as the read's metrics land.
function storedAttributes(namespace, dimensions, accountId, region) {
  const attributes = { Namespace: namespace };

  for (const [name, value] of Object.entries(dimensions)) {
    attributes[`Dimensions.${name}`] = value;
  }

  if (accountId) {
    attributes["resource.cloud.account.id"] = accountId;
  }

  if (region) {
    attributes["resource.cloud.region"] = region;
  }

  return attributes;
}

function fixtureOf(namespace, dimensions, accountId, region) {
  const metricName = `amazonaws.com/${namespace}/Sample`;
  const attributes = storedAttributes(namespace, dimensions, accountId, region);
  const resource = monitored.resolveCloudMonitoredResource({
    metricName,
    attributes,
  });

  return {
    namespace,
    dimensions,
    accountId,
    region,
    resource: resource
      ? {
          resourceType: resource.resourceType,
          name: resource.name,
          providerResourceId: resource.providerResourceId,
          accountId: resource.accountId,
          region: resource.region,
          identityKey: resource.identityKey,
          telemetryAttributes: resource.telemetryAttributes,
          identifier: monitored.buildCloudMonitoredResourceIdentifier(resource),
          nameCandidates:
            monitored.getCloudMonitoredResourceNameCandidates(resource),
        }
      : null,
  };
}

function writeFixtures() {
  const fixtures = [];

  for (const rule of catalog.AWS_CLOUDWATCH_RESOURCE_RULES) {
    const dimensions = {};

    for (const name of rule.identityDimensions) {
      dimensions[name] = sampleValue(name);
    }
    for (const [name, value] of Object.entries(
      rule.requiredDimensionValues || {},
    )) {
      dimensions[name] = value;
    }

    // As a read files it: the account and the Region known.
    fixtures.push(
      fixtureOf(rule.namespace, dimensions, "210987654321", "eu-west-1"),
    );
    // A GovCloud Region, in its own partition.
    fixtures.push(
      fixtureOf(rule.namespace, dimensions, "210987654321", "us-gov-west-1"),
    );
    // Without the account: an ARN that needs it is none.
    fixtures.push(fixtureOf(rule.namespace, dimensions, "", "eu-west-1"));

    // The dimensions an ARN takes beside the identity, there too.
    const withAll = { ...dimensions };
    const asked = new Set();
    if (rule.getArn) {
      rule.getArn({
        partition: "aws",
        region: "eu-west-1",
        accountId: "210987654321",
        dimensions: markedDimensions(asked),
      });
    }
    for (const name of asked) {
      withAll[name] = withAll[name] || sampleValue(name);
    }
    if (Object.keys(withAll).length > Object.keys(dimensions).length) {
      fixtures.push(
        fixtureOf(rule.namespace, withAll, "210987654321", "eu-west-1"),
      );
    }

    // An excluded dimension makes it another rule's, or none's.
    for (const name of rule.excludedDimensions || []) {
      fixtures.push(
        fixtureOf(
          rule.namespace,
          { ...dimensions, [name]: sampleValue(name) },
          "210987654321",
          "eu-west-1",
        ),
      );
    }

    // A required value another value holds is no series of the rule's.
    for (const name of Object.keys(rule.requiredDimensionValues || {})) {
      fixtures.push(
        fixtureOf(
          rule.namespace,
          { ...dimensions, [name]: "Other" },
          "210987654321",
          "eu-west-1",
        ),
      );
    }
  }

  // A name long enough to be cut, and one of no rule at all.
  fixtures.push(
    fixtureOf(
      "AWS/Lambda",
      { FunctionName: `orders-${"x".repeat(120)}` },
      "210987654321",
      "eu-west-1",
    ),
  );
  fixtures.push(
    fixtureOf(
      "AWS/Usage",
      { Service: "EC2", Resource: "vCPU" },
      "210987654321",
      "eu-west-1",
    ),
  );

  return fixtures;
}

function write(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(value, null, 1)}\n`);
}

write(CATALOG_OUT, writeCatalog());
write(FIXTURES_OUT, writeFixtures());

// eslint-disable-next-line no-console
console.log(`Wrote ${path.relative(REPO_ROOT, CATALOG_OUT)}`);
// eslint-disable-next-line no-console
console.log(`Wrote ${path.relative(REPO_ROOT, FIXTURES_OUT)}`);
