import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT ONE PUSH MAY HOLD, AS THE SERVER HAS IT (#18713): the points on the
 * limits of "Prometheus, Loki, Splunk, Datadog & Sentry", in every docs
 * language, held to the server's constants and to the ingress. A limit that
 * changes there changes on the page too.
 */

const REPOSITORY: string = path.resolve(__dirname, "../../../../..");
const CONTENT: string = path.join(
  REPOSITORY,
  "packages/App/FeatureSet/Docs/Content",
);
const CRATES: string = path.join(REPOSITORY, "rust/crates");
const ENDPOINTS: string = path.join(CRATES, "ou-ingest/src/compatible");
const INGRESS: string = path.join(
  REPOSITORY,
  "packages/Nginx/default.conf.template",
);
const PAGE: string = "telemetry/compatible-endpoints.md";
const HEADING: string = "## Limits and ingestion budgets";

const KB: number = 1024;
const MB: number = 1024 * KB;

const PERSIAN_DIGITS: string = "۰۱۲۳۴۵۶۷۸۹";

function read(file: string): string {
  return fs.readFileSync(file, "utf8");
}

const LANGUAGES: Array<string> = fs
  .readdirSync(CONTENT)
  .filter((entry: string) => {
    return fs.existsSync(path.join(CONTENT, entry, PAGE));
  })
  .sort();

// A constant of the server, as in `const RECORD_BYTES: usize = 1024;`.
function constant(file: string, name: string): number {
  const written: RegExpMatchArray | null = read(path.join(CRATES, file)).match(
    new RegExp(`\\bconst ${name}: usize = ([\\d_* ]+);`),
  );

  if (!written) {
    throw new Error(`${file} has no constant ${name}`);
  }

  return written[1]!
    .replace(/_/g, "")
    .split("*")
    .reduce((product: number, factor: string) => {
      return product * Number(factor);
    }, 1);
}

// The Rust sources of the endpoints, without their tests.
function endpointSources(folder: string): Array<string> {
  return fs
    .readdirSync(folder, { withFileTypes: true })
    .flatMap((entry: fs.Dirent) => {
      const file: string = path.join(folder, entry.name);

      if (entry.isDirectory()) {
        return endpointSources(file);
      }

      return entry.name === "tests.rs" ? [] : [read(file)];
    });
}

function headings(markdown: string): Array<string> {
  return markdown.split("\n").filter((line: string) => {
    return line.startsWith("## ");
  });
}

// The points of the section that is the English page's "Limits and ingestion budgets".
function points(language: string): Array<string> {
  const markdown: string = read(path.join(CONTENT, language, PAGE));
  const at: number = headings(read(path.join(CONTENT, "en", PAGE))).indexOf(
    HEADING,
  );
  const lines: Array<string> = markdown.split("\n");
  const start: number = lines.indexOf(headings(markdown)[at]!);
  const end: number = lines.findIndex((line: string, index: number) => {
    return index > start && line.startsWith("## ");
  });

  return lines.slice(start + 1, end).filter((line: string) => {
    return line.startsWith("- ");
  });
}

function ascending(numbers: Array<number>): Array<number> {
  return [...numbers].sort((a: number, b: number) => {
    return a - b;
  });
}

/*
 * The numbers a line states, code aside, from the smallest: in Latin digits
 * and without the thousands separators its language writes (2,000 / 2.000 /
 * 2 000 / ۲٬۰۰۰).
 */
function numbersIn(line: string): Array<number> {
  const plain: string = line
    .replace(/`[^`]*`/g, "")
    .replace(/[۰-۹]/g, (digit: string) => {
      return String(PERSIAN_DIGITS.indexOf(digit));
    })
    .replace(/(\d)[,.\u066c\u00a0\u202f ](?=\d{3}\b)/g, "$1");

  return ascending((plain.match(/\d+/g) || []).map(Number));
}

const BODY_BYTES: number = constant(
  "ou-ingest/src/secondary/mod.rs",
  "LARGE_BODY_LIMIT",
);
const UNPACKED: string = "ou-telemetry/src/unpacked.rs";
const UNPACKED_BYTES: number = constant(UNPACKED, "MAX_UNPACKED_BYTES");
const RECORD_BYTES: number = constant(UNPACKED, "RECORD_BYTES");
const JSON_PART_BYTES: number = constant(UNPACKED, "JSON_PART_BYTES");
const MESSAGE_PACK_VALUES: number = constant(
  "ou-ingest/src/msgpack.rs",
  "MSGPACK_DEFAULT_MAX_ELEMENTS",
);

describe("Prometheus, Loki, Splunk, Datadog & Sentry: what one push may hold", () => {
  it("is read within the same limit by every endpoint of the page", () => {
    const limits: Array<string> = endpointSources(ENDPOINTS).flatMap(
      (source: string) => {
        return Array.from(
          source.matchAll(/\b(?:read|decode)_\w+_http\(([^)]*)\)/g),
          (call: RegExpMatchArray) => {
            return call[1]!;
          },
        );
      },
    );

    expect(limits.length).toBeGreaterThan(0);
    expect(
      limits.filter((args: string) => {
        return !args.includes("LARGE_BODY_LIMIT");
      }),
    ).toEqual([]);
  });

  it.each(LANGUAGES)(
    "says the size of a request and of its body as the ingress and the server have them (%s)",
    (language: string) => {
      const accepted: Array<number> = Array.from(
        read(INGRESS).matchAll(
          /^\s*location \/telemetry \{[\s\S]*?client_max_body_size (\d+)M;/gm,
        ),
        (location: RegExpMatchArray) => {
          return Number(location[1]);
        },
      );

      expect(new Set(accepted).size).toBe(1);
      expect(numbersIn(points(language)[0]!)).toEqual(
        ascending([accepted[0]!, BODY_BYTES / MB]),
      );
    },
  );

  it.each(LANGUAGES)(
    "says what the records of a request may come to as the server counts them (%s)",
    (language: string) => {
      const mostRecords: number =
        Math.floor(UNPACKED_BYTES / RECORD_BYTES / 10_000) * 10_000;

      expect(numbersIn(points(language)[1]!)).toEqual(
        ascending([
          UNPACKED_BYTES / MB,
          RECORD_BYTES / KB,
          BODY_BYTES / MB,
          mostRecords,
          JSON_PART_BYTES,
          MESSAGE_PACK_VALUES,
        ]),
      );
    },
  );

  it.each(LANGUAGES)(
    "says what to do about a refused request (%s)",
    (language: string) => {
      const refused: string = points(language)[2]!;

      expect(refused).toContain("`413`");
      expect(refused).toContain("`max_samples_per_send`");
      expect(numbersIn(refused)).toEqual(numbersIn(points("en")[2]!));
    },
  );
});
