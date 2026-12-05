import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * The metric instruments OneUptime records about itself, read from its code:
 * every Telemetry.getCounter({ name: ... }) and its siblings, and every
 * meter.createCounter(name, ...) and its siblings, in packages/Common/Server,
 * where all of them are made (App, the probe and the workers record through
 * AppMetrics and the others).
 *
 * Read with TypeScript's parser rather than searched for, so that the code
 * samples some files hold in strings and comments (OpenTelemetry code a
 * customer might write) are not taken for OneUptime's own. A name written as
 * a constant of the same file is read from it; a name the code computes
 * (Telemetry's own getCounter, which takes any) is no instrument of its own.
 *
 * For tests that hold what describes these metrics to them: the chart's alert
 * rules and Grafana dashboard (#12831) and the docs page that lists them
 * (#12832). Not a test file itself (jest only collects *.test.ts).
 */

export enum OwnInstrumentKind {
  Counter = "counter",
  UpDownCounter = "up-down counter",
  Histogram = "histogram",
  Gauge = "gauge",
  ObservableCounter = "observable counter",
  ObservableUpDownCounter = "observable up-down counter",
  ObservableGauge = "observable gauge",
}

export interface OwnInstrument {
  // As OneUptime names it: worker.job.count.
  name: string;
  kind: OwnInstrumentKind;
  // UCUM, as written ("ms", "By", "1"), or null when the code sets none.
  unit: string | null;
  // The file it is made in, from the repository's root.
  file: string;
}

const REPOSITORY_DIRECTORY: string = path.resolve(__dirname, "../../../..");

const SCANNED_DIRECTORY: string = path.join(
  REPOSITORY_DIRECTORY,
  "packages",
  "Common",
  "Server",
);

// Telemetry's methods, by the kind of instrument each makes.
const TELEMETRY_METHODS: Record<string, OwnInstrumentKind> = {
  getCounter: OwnInstrumentKind.Counter,
  getGauge: OwnInstrumentKind.UpDownCounter,
  getHistogram: OwnInstrumentKind.Histogram,
  getObservableGauge: OwnInstrumentKind.ObservableGauge,
  getObservableCounter: OwnInstrumentKind.ObservableCounter,
  getObservableUpDownCounter: OwnInstrumentKind.ObservableUpDownCounter,
};

// An OpenTelemetry meter's methods, by the same.
const METER_METHODS: Record<string, OwnInstrumentKind> = {
  createCounter: OwnInstrumentKind.Counter,
  createUpDownCounter: OwnInstrumentKind.UpDownCounter,
  createHistogram: OwnInstrumentKind.Histogram,
  createGauge: OwnInstrumentKind.Gauge,
  createObservableGauge: OwnInstrumentKind.ObservableGauge,
  createObservableCounter: OwnInstrumentKind.ObservableCounter,
  createObservableUpDownCounter: OwnInstrumentKind.ObservableUpDownCounter,
};

const MENTIONS: RegExp =
  /\.(getCounter|getGauge|getHistogram|getObservableGauge|getObservableCounter|getObservableUpDownCounter|createCounter|createUpDownCounter|createHistogram|createGauge|createObservableGauge|createObservableCounter|createObservableUpDownCounter)\(/;

const listTypeScriptFiles: (directory: string) => Array<string> = (
  directory: string,
): Array<string> => {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (entry.name === "node_modules" || entry.name === "build") {
      continue;
    }

    const entryPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...listTypeScriptFiles(entryPath));
    } else if (entry.name.endsWith(".ts") && !entry.name.endsWith(".d.ts")) {
      files.push(entryPath);
    }
  }

  return files;
};

// The string constants a file declares at any depth: const NAME = "...".
const readStringConstants: (source: ts.SourceFile) => Map<string, string> = (
  source: ts.SourceFile,
): Map<string, string> => {
  const constants: Map<string, string> = new Map();

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.initializer &&
      ts.isStringLiteralLike(node.initializer)
    ) {
      constants.set(node.name.text, node.initializer.text);
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return constants;
};

const readString: (
  node: ts.Node | undefined,
  constants: Map<string, string>,
) => string | null = (
  node: ts.Node | undefined,
  constants: Map<string, string>,
): string | null => {
  if (!node) {
    return null;
  }

  if (ts.isStringLiteralLike(node)) {
    return node.text;
  }

  if (ts.isIdentifier(node)) {
    return constants.get(node.text) ?? null;
  }

  return null;
};

const readProperty: (
  objectLiteral: ts.Node | undefined,
  property: string,
) => ts.Expression | undefined = (
  objectLiteral: ts.Node | undefined,
  property: string,
): ts.Expression | undefined => {
  if (!objectLiteral || !ts.isObjectLiteralExpression(objectLiteral)) {
    return undefined;
  }

  for (const element of objectLiteral.properties) {
    if (
      ts.isPropertyAssignment(element) &&
      (ts.isIdentifier(element.name) || ts.isStringLiteral(element.name)) &&
      element.name.text === property
    ) {
      return element.initializer;
    }
  }

  return undefined;
};

let readInstruments: Array<OwnInstrument> | null = null;

export const readOwnMetricInstruments: () => Array<OwnInstrument> =
  (): Array<OwnInstrument> => {
    if (readInstruments) {
      return readInstruments;
    }

    const instruments: Array<OwnInstrument> = [];

    for (const file of listTypeScriptFiles(SCANNED_DIRECTORY)) {
      const text: string = fs.readFileSync(file, "utf8");

      if (!MENTIONS.test(text)) {
        continue;
      }

      const source: ts.SourceFile = ts.createSourceFile(
        file,
        text,
        ts.ScriptTarget.Latest,
        true,
      );
      const constants: Map<string, string> = readStringConstants(source);
      const relativeFile: string = path
        .relative(REPOSITORY_DIRECTORY, file)
        .split(path.sep)
        .join("/");

      const visit: (node: ts.Node) => void = (node: ts.Node): void => {
        if (
          ts.isCallExpression(node) &&
          ts.isPropertyAccessExpression(node.expression)
        ) {
          const method: string = node.expression.name.text;
          let name: string | null = null;
          let unit: string | null = null;
          let kind: OwnInstrumentKind | undefined = undefined;

          if (TELEMETRY_METHODS[method]) {
            kind = TELEMETRY_METHODS[method];
            name = readString(
              readProperty(node.arguments[0], "name"),
              constants,
            );
            unit = readString(
              readProperty(node.arguments[0], "unit"),
              constants,
            );
          } else if (METER_METHODS[method]) {
            kind = METER_METHODS[method];
            name = readString(node.arguments[0], constants);
            unit = readString(
              readProperty(node.arguments[1], "unit"),
              constants,
            );
          }

          if (kind && name) {
            instruments.push({
              name: name,
              kind: kind,
              unit: unit,
              file: relativeFile,
            });
          }
        }

        ts.forEachChild(node, visit);
      };

      visit(source);
    }

    readInstruments = instruments.sort(
      (a: OwnInstrument, b: OwnInstrument): number => {
        return a.name.localeCompare(b.name);
      },
    );

    return readInstruments;
  };

/*
 * The names Prometheus gives an instrument's series, as OneUptime's
 * Prometheus endpoint (@opentelemetry/exporter-prometheus) writes them:
 * every character but letters, digits and _ becomes _, a counter's name ends
 * in _total, and a histogram is _bucket, _sum and _count. No unit is added
 * to a name. (Prometheus's own OTLP receiver names them otherwise: it adds
 * the unit, as in http_server_request_duration_milliseconds.)
 */
export const prometheusSeriesNames: (
  instrument: OwnInstrument,
) => Array<string> = (instrument: OwnInstrument): Array<string> => {
  const base: string = instrument.name.replace(/[^a-zA-Z0-9_]/g, "_");

  switch (instrument.kind) {
    case OwnInstrumentKind.Counter:
    case OwnInstrumentKind.ObservableCounter:
      return [base.endsWith("_total") ? base : `${base}_total`];
    case OwnInstrumentKind.Histogram:
      return [`${base}_bucket`, `${base}_sum`, `${base}_count`];
    default:
      return [base];
  }
};
