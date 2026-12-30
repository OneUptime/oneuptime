import fs from "fs";
import path from "path";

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

const DOCS_PAGE_FILE: string = path.join(
  REPOSITORY_DIRECTORY,
  "packages",
  "App",
  "FeatureSet",
  "Docs",
  "Content",
  "en",
  "self-hosted",
  "monitor-oneuptime.md",
);

const DOCS_KIND_MAP: Record<string, OwnInstrumentKind> = {
  counter: OwnInstrumentKind.Counter,
  "up-down counter": OwnInstrumentKind.UpDownCounter,
  histogram: OwnInstrumentKind.Histogram,
  gauge: OwnInstrumentKind.Gauge,
  "observable counter": OwnInstrumentKind.ObservableCounter,
  "observable up-down counter": OwnInstrumentKind.ObservableUpDownCounter,
  "observable gauge": OwnInstrumentKind.ObservableGauge,
};

let readInstruments: Array<OwnInstrument> | null = null;

export const readOwnMetricInstruments: () => Array<OwnInstrument> =
  (): Array<OwnInstrument> => {
    if (readInstruments) {
      return readInstruments;
    }

    const instruments: Array<OwnInstrument> = [];
    const relativeFile: string = path
      .relative(REPOSITORY_DIRECTORY, DOCS_PAGE_FILE)
      .split(path.sep)
      .join("/");
    const text: string = fs.readFileSync(DOCS_PAGE_FILE, "utf8");
    const rowPattern: RegExp =
      /^\|\s*`([a-z][a-z0-9._-]+)`\s*\|\s*([^|]+?)\s*\|\s*`([^`]+)`\s*\|/;

    for (const line of text.split("\n")) {
      const match: RegExpExecArray | null = rowPattern.exec(line);

      if (!match) {
        continue;
      }

      const kind: OwnInstrumentKind | undefined =
        DOCS_KIND_MAP[match[2]!.trim().toLowerCase()];

      if (!kind) {
        continue;
      }

      instruments.push({
        name: match[1]!,
        kind,
        unit: match[3]!,
        file: relativeFile,
      });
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
