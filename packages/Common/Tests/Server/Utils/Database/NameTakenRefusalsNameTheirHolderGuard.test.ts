import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { escapeRegExp } from "../../../../Utils/RegExpEscape";

/*
 * EVERY REFUSAL OF A TAKEN NAME NAMES THE RECORD THAT HAS IT (#11397).
 *
 * The Terraform provider names the record that holds a taken name, with the
 * line that imports it, when the refusal carries its id (takenById). Every
 * check that refuses a taken name hands the record it found to NameTakenBy,
 * which names it to a caller who may read it and to nobody else
 * (NameTakenByPostgres holds each one to that on real rows). A thrower
 * added without it would say only that the name is taken - to everyone,
 * whoever may read the record - and nothing would notice.
 *
 * So this reads every server source that throws a NameTakenException and
 * fails on one whose refusal is handed no holder from NameTakenBy: an
 * expression that asks it (NameTakenBy.getHolder, NameTakenBy.find), or a
 * name the same file sets from one. The one refusal left out says why: a
 * unique index's (PostgresErrorTranslator) knows nothing of the caller, and
 * the service that ran the write names its record (DatabaseService's
 * getExceptionOfWrite, which this holds too). The checks are pure functions
 * over the sources, pinned on small fixtures first.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../../..");

const SOURCE_ROOTS: ReadonlyArray<string> = [
  "packages/Common/Server",
  // ee's own server code, where it is checked out.
  "ee/Server",
];

// Refusals that name no holder, and why.
const LEFT_OUT: Readonly<Record<string, string>> = {
  "packages/Common/Server/Utils/Database/PostgresErrorTranslator.ts":
    "A unique index's refusal knows nothing of the caller: the service that ran the write names its record (DatabaseService.getExceptionOfWrite).",
};

/*
 * Hoisted, as in TableFoldIntoGuard: wrap-regex and prettier disagree about
 * a regex literal a member expression reads.
 */
const THROWN: RegExp = /new\s+NameTakenException\s*\(/g;
const SOURCE_FILE: RegExp = /\.ts$/;
const ASKS_NAME_TAKEN_BY: RegExp = /\bNameTakenBy\.(?:getHolder|find)\s*\(/;
const IDENTIFIER: RegExp = /^[A-Za-z_$][\w$]*$/;

export interface Refusal {
  file: string;
  line: number;
  // The call's arguments, as written.
  args: Array<string>;
}

/*
 * The arguments of the call whose "(" is at `open`, split where a comma
 * stands outside every bracket, string and template literal.
 */
export const readArguments: (text: string, open: number) => Array<string> = (
  text: string,
  open: number,
): Array<string> => {
  const args: Array<string> = [];
  // What each open bracket, string or template literal is waiting for.
  const closers: Array<string> = [];
  let start: number = open + 1;

  for (let index: number = open + 1; index < text.length; index++) {
    const character: string = text[index]!;
    const waiting: string | undefined = closers[closers.length - 1];

    if (waiting === '"' || waiting === "'") {
      if (character === "\\") {
        index++;
      } else if (character === waiting) {
        closers.pop();
      }
      continue;
    }

    if (waiting === "`") {
      if (character === "\\") {
        index++;
      } else if (character === "`") {
        closers.pop();
      } else if (character === "$" && text[index + 1] === "{") {
        closers.push("}");
        index++;
      }
      continue;
    }

    if (character === '"' || character === "'" || character === "`") {
      closers.push(character);
      continue;
    }

    if (character === "(") {
      closers.push(")");
      continue;
    }

    if (character === "[") {
      closers.push("]");
      continue;
    }

    if (character === "{") {
      closers.push("}");
      continue;
    }

    if (character === ")" && closers.length === 0) {
      const last: string = text.slice(start, index).trim();

      if (last) {
        args.push(last);
      }

      return args;
    }

    if (character === waiting) {
      closers.pop();
      continue;
    }

    if (character === "," && closers.length === 0) {
      args.push(text.slice(start, index).trim());
      start = index + 1;
    }
  }

  return args;
};

// Every NameTakenException a file throws, with its arguments.
export const findRefusals: (file: string, text: string) => Array<Refusal> = (
  file: string,
  text: string,
): Array<Refusal> => {
  const refusals: Array<Refusal> = [];

  for (const match of text.matchAll(THROWN)) {
    const open: number = (match.index || 0) + match[0].length - 1;

    refusals.push({
      file: file,
      line: text.slice(0, open).split("\n").length,
      args: readArguments(text, open),
    });
  }

  return refusals;
};

// A holder from NameTakenBy: asked of it there, or a name the file sets from it.
export const isHolderFromNameTakenBy: (
  holder: string | undefined,
  text: string,
) => boolean = (holder: string | undefined, text: string): boolean => {
  if (!holder) {
    return false;
  }

  if (ASKS_NAME_TAKEN_BY.test(holder)) {
    return true;
  }

  if (!IDENTIFIER.test(holder)) {
    return false;
  }

  return new RegExp(
    `\\b${escapeRegExp(holder)}\\b(?:\\s*:\\s*[\\w<>|\\s]+)?\\s*=\\s*await\\s+NameTakenBy\\.(?:getHolder|find)\\s*\\(`,
  ).test(text);
};

// The refusals that name no holder from NameTakenBy, and are not left out with a reason.
export const auditRefusals: (data: {
  files: ReadonlyArray<{ path: string; text: string }>;
  leftOut: Readonly<Record<string, string>>;
}) => { refusals: Array<Refusal>; unnamed: Array<string> } = (data: {
  files: ReadonlyArray<{ path: string; text: string }>;
  leftOut: Readonly<Record<string, string>>;
}): { refusals: Array<Refusal>; unnamed: Array<string> } => {
  const refusals: Array<Refusal> = [];
  const unnamed: Array<string> = [];

  for (const file of data.files) {
    for (const refusal of findRefusals(file.path, file.text)) {
      refusals.push(refusal);

      if (data.leftOut[file.path]) {
        continue;
      }

      if (!isHolderFromNameTakenBy(refusal.args[1], file.text)) {
        unnamed.push(`${file.path}:${refusal.line}`);
      }
    }
  }

  return { refusals, unnamed };
};

function sourceFiles(): Array<{ path: string; text: string }> {
  const found: Array<{ path: string; text: string }> = [];

  const walk: (directory: string) => void = (directory: string): void => {
    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      const full: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        if (entry.name !== "node_modules" && entry.name !== "build") {
          walk(full);
        }
      } else if (SOURCE_FILE.test(entry.name)) {
        found.push({
          path: path.relative(REPOSITORY_ROOT, full).split(path.sep).join("/"),
          text: fs.readFileSync(full, "utf-8"),
        });
      }
    }
  };

  for (const root of SOURCE_ROOTS) {
    const absolute: string = path.join(REPOSITORY_ROOT, root);

    if (fs.existsSync(absolute)) {
      walk(absolute);
    }
  }

  return found;
}

describe("the audit, on fixtures", () => {
  test("reads a call's arguments, whatever strings and brackets they hold", () => {
    const text: string =
      'throw new NameTakenException(`A variable named "${name}" already exists, (not, this)`, await NameTakenBy.find({ service: this, query: { a: [1, 2] }, props: props }));';

    expect(findRefusals("Fixture.ts", text)).toEqual([
      {
        file: "Fixture.ts",
        line: 1,
        args: [
          '`A variable named "${name}" already exists, (not, this)`',
          "await NameTakenBy.find({ service: this, query: { a: [1, 2] }, props: props })",
        ],
      },
    ]);
  });

  test("a holder asked of NameTakenBy, or set from it in the file, names the record", () => {
    const setFromIt: string =
      "const holder: NameHolder = await NameTakenBy.find({ ... });\nthrow new NameTakenException(message, holder);";

    expect(
      auditRefusals({
        files: [
          {
            path: "Asked.ts",
            text: "throw new NameTakenException(message, await NameTakenBy.getHolder({ record: clash }));",
          },
          { path: "Set.ts", text: setFromIt },
        ],
        leftOut: {},
      }).unnamed,
    ).toEqual([]);
  });

  test("a refusal with no holder, or one from anywhere else, is reported", () => {
    expect(
      auditRefusals({
        files: [
          {
            path: "Bare.ts",
            text: 'throw new NameTakenException("Taken.");',
          },
          {
            path: "Archived.ts",
            text: 'throw new NameTakenException("Taken.", { isArchived: true });',
          },
          {
            path: "Other.ts",
            text: 'const holder: NameHolder = { id: clash.id };\nthrow new NameTakenException("Taken.", holder);',
          },
        ],
        leftOut: {},
      }).unnamed,
    ).toEqual(["Bare.ts:1", "Archived.ts:1", "Other.ts:2"]);
  });

  test("a file left out with its reason is not reported", () => {
    expect(
      auditRefusals({
        files: [
          {
            path: "Index.ts",
            text: 'return new NameTakenException("Taken.");',
          },
        ],
        leftOut: { "Index.ts": "The index knows nothing of the caller." },
      }).unnamed,
    ).toEqual([]);
  });
});

describe("the server", () => {
  const files: Array<{ path: string; text: string }> = sourceFiles();
  const audit: { refusals: Array<Refusal>; unnamed: Array<string> } =
    auditRefusals({ files: files, leftOut: LEFT_OUT });

  test("throws a taken name's refusal from every check that holds names (the check below is not vacuous)", () => {
    const throwers: Array<string> = Array.from(
      new Set<string>(
        audit.refusals.map((refusal: Refusal): string => {
          return refusal.file;
        }),
      ),
    );

    expect(throwers.length).toBeGreaterThanOrEqual(15);
    expect(throwers).toEqual(
      expect.arrayContaining([
        "packages/Common/Server/Services/DatabaseService.ts",
        "packages/Common/Server/Utils/Database/RequiredUniqueNames.ts",
        "packages/Common/Server/Utils/Database/UniqueNameInProject.ts",
        "packages/Common/Server/Utils/Database/ArchivableValueGuard.ts",
        "packages/Common/Server/Utils/Telemetry/DiscoveredResourceCreate.ts",
        "packages/Common/Server/Utils/Telemetry/DiscoveredResourceUpdate.ts",
        "packages/Common/Server/Services/ProjectService.ts",
      ]),
    );
  });

  test("every refusal of a taken name names the record that has it, through NameTakenBy", () => {
    expect(audit.unnamed).toEqual([]);
  });

  test("each file left out throws one, and says why", () => {
    for (const [file, reason] of Object.entries(LEFT_OUT)) {
      expect({
        file,
        throws: audit.refusals.some((refusal: Refusal): boolean => {
          return refusal.file === file;
        }),
        hasReason: reason.length > 0,
      }).toEqual({ file, throws: true, hasReason: true });
    }
  });

  test("the unique index's refusal is named by the service that ran the write", () => {
    const service: string = files.find(
      (file: { path: string; text: string }): boolean => {
        return (
          file.path === "packages/Common/Server/Services/DatabaseService.ts"
        );
      },
    )!.text;

    expect(service).toContain("private async getExceptionOfWrite(");
    expect(service).toContain(").postgresKeyColumns;");
    expect(service).toContain(
      "throw await this.getExceptionOfWrite(error as Exception, {",
    );
  });
});
