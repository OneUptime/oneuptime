import { handleError } from "../Core/ErrorHandler";
import chalk from "chalk";
import fs from "fs";
import path from "path";

/*
 * The Rust CLI (rust/crates/ou-cli) is held, byte for byte, to what this
 * CLI prints for an error: rust/crates/ou-cli/fixtures/node_error_handler.json
 * holds what handleError printed for each case, made by
 * Scripts/RustCodegen/GenerateCliErrorFixtures.js. When handleError changes
 * what it prints, this test fails until the fixture is made again, and the
 * Rust CLI's test then fails until it prints the same.
 */

interface FixtureCase {
  message: string;
  context: { resource?: string; operation?: string; hint?: string };
  exitCode: number;
  plain: string;
  color: string;
  json: string;
}

interface Printed {
  stderr: string;
  exitCode: number | undefined;
}

const FIXTURE_PATH: string = path.resolve(
  __dirname,
  "../../../rust/crates/ou-cli/fixtures/node_error_handler.json",
);

const CASES: Array<FixtureCase> = (
  JSON.parse(fs.readFileSync(FIXTURE_PATH, "utf8")) as {
    cases: Array<FixtureCase>;
  }
).cases;

function printed(
  fixtureCase: FixtureCase,
  argv: Array<string>,
  noColor: boolean,
): Printed {
  const lines: Array<string> = [];
  let exitCode: number | undefined = undefined;
  const savedArgv: Array<string> = process.argv;
  const savedNoColor: string | undefined = process.env["NO_COLOR"];
  const errorSpy: jest.SpyInstance = jest
    .spyOn(console, "error")
    .mockImplementation((...args: Array<unknown>): void => {
      lines.push(`${args.join(" ")}\n`);
    });
  const exitSpy: jest.SpyInstance = jest
    .spyOn(process, "exit")
    .mockImplementation(((code?: number): void => {
      exitCode = code;
    }) as never);

  process.argv = argv;
  if (noColor) {
    process.env["NO_COLOR"] = "1";
  } else {
    delete process.env["NO_COLOR"];
  }

  try {
    handleError(new Error(fixtureCase.message), fixtureCase.context);
  } finally {
    process.argv = savedArgv;
    if (savedNoColor === undefined) {
      delete process.env["NO_COLOR"];
    } else {
      process.env["NO_COLOR"] = savedNoColor;
    }
    errorSpy.mockRestore();
    exitSpy.mockRestore();
  }

  return { stderr: lines.join(""), exitCode };
}

describe("the fixture the Rust CLI's errors are held to", () => {
  const ARGV: Array<string> = ["node", "oneuptime"];
  let savedLevel: chalk.Level;

  // A terminal's 16 colours, as the generator asks chalk for them.
  beforeAll(() => {
    savedLevel = chalk.level;
    chalk.level = 1;
  });

  afterAll(() => {
    chalk.level = savedLevel;
  });

  it("covers every kind of error the handler tells apart", () => {
    expect(CASES.length).toBeGreaterThanOrEqual(35);
    expect(
      new Set(
        CASES.map((fixtureCase: FixtureCase): number => {
          return fixtureCase.exitCode;
        }),
      ),
    ).toEqual(new Set([1, 2, 3]));
  });

  it.each(
    CASES.map((fixtureCase: FixtureCase): [string, FixtureCase] => {
      return [JSON.stringify(fixtureCase.message), fixtureCase];
    }),
  )("prints %s as the fixture says", (_: string, fixtureCase: FixtureCase) => {
    const plain: Printed = printed(fixtureCase, ARGV, true);
    const color: Printed = printed(fixtureCase, ARGV, false);
    const json: Printed = printed(fixtureCase, [...ARGV, "--json"], false);

    expect(plain).toEqual({
      stderr: fixtureCase.plain,
      exitCode: fixtureCase.exitCode,
    });
    expect(color).toEqual({
      stderr: fixtureCase.color,
      exitCode: fixtureCase.exitCode,
    });
    expect(json).toEqual({
      stderr: fixtureCase.json,
      exitCode: fixtureCase.exitCode,
    });
  });
});
