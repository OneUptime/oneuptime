import { Command } from "commander";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import {
  DoctorCommandOptions,
  doctorTargetOf,
} from "../Commands/OperatorCommands";
import { buildProgram } from "../Program";
import { doctorArgvOf } from "../Utils/InstallationDoctor";

/*
 * `oneuptime doctor --compose` and `oneuptime doctor --kubernetes` (#12819):
 * the doctor of an installation itself, from the CLI on any computer. These
 * run the real doctors (Scripts/Install/OneDoctor.js): npm run doctor's of
 * a folder, a stand-in Doctor.js there, and the Kubernetes doctor with a
 * stand-in kubectl on PATH.
 */

interface DoctorReport {
  tool: string;
  target: { kind: string; context: string | null; folder: string | null };
  findings: Array<{ id: string; level: string; title: string }>;
  skipped: Array<{ id: string; title: string }>;
  exitCode: number;
}

// What the stand-in Doctor.js was run with.
interface ComposeRun {
  argv: Array<string>;
  cwd: string;
}

/*
 * npm run doctor's stand-in: it writes what it was run with into the
 * folder, and exits with 1, as npm run doctor does when something needs
 * fixing.
 */
const STAND_IN_DOCTOR: string = [
  'const fs = require("fs");',
  'const path = require("path");',
  'fs.writeFileSync(path.join(process.cwd(), "ran.json"), JSON.stringify({ argv: process.argv.slice(2), cwd: process.cwd() }));',
  "process.exit(1);",
].join("\n");

/*
 * kubectl's stand-in: it keeps each call's arguments, runs, and knows no
 * context named staging.
 */
const STAND_IN_KUBECTL: string = [
  "#!/usr/bin/env node",
  'const fs = require("fs");',
  'fs.appendFileSync(process.env["STAND_IN_KUBECTL_CALLS"], JSON.stringify(process.argv.slice(2)) + "\\n");',
  'if (process.argv[2] === "version") { process.stdout.write("{}"); process.exit(0); }',
  "process.stderr.write('error: context \"staging\" does not exist\\n');",
  "process.exit(1);",
].join("\n");

type DoctorTarget = ReturnType<typeof doctorTargetOf>;

// The installation each command line checks, or why it checks none.
const TARGETS: Array<[DoctorCommandOptions, DoctorTarget]> = [
  [{}, { target: null }],
  [{ compose: true }, { target: "compose" }],
  [{ compose: "/opt/oneuptime" }, { target: "compose" }],
  [{ kubernetes: true, namespace: "prod" }, { target: "kubernetes" }],
  [
    { compose: true, kubernetes: true },
    {
      problem:
        "--compose and --kubernetes check different installations: give one of them.",
    },
  ],
  [
    { logs: true },
    {
      problem:
        "--logs is for checking an installation: give --compose (Docker Compose) or --kubernetes with it.",
    },
  ],
  [
    { namespace: "prod" },
    {
      problem:
        "--namespace is for checking an installation: give --compose (Docker Compose) or --kubernetes with it.",
    },
  ],
];

function idsOf(entries: Array<{ id: string }>): Array<string> {
  return entries.map((entry: { id: string }): string => {
    return entry.id;
  });
}

describe("oneuptime doctor --compose and --kubernetes (#12819)", () => {
  let work: string;
  let printed: Array<string>;
  let exitSpy: jest.SpyInstance;
  const originalPath: string | undefined = process.env["PATH"];

  function createProgram(): Command {
    const program: Command = buildProgram();
    const silence: (cmd: Command) => void = (cmd: Command): void => {
      cmd.exitOverride();
      cmd.configureOutput({
        writeOut: () => {},
        writeErr: () => {},
      });
      cmd.commands.forEach(silence);
    };
    silence(program);
    return program;
  }

  async function runCli(args: Array<string>): Promise<void> {
    await createProgram().parseAsync(["node", "oneuptime", ...args]);
  }

  function reportPrinted(): DoctorReport {
    return JSON.parse(printed.join("\n")) as DoctorReport;
  }

  // A folder Docker Compose installed OneUptime in, with npm run doctor's stand-in.
  function composeFolder(): string {
    const folder: string = path.join(work, "oneuptime");

    fs.mkdirSync(path.join(folder, "Scripts", "Install"), { recursive: true });
    fs.writeFileSync(
      path.join(folder, "Scripts", "Install", "Doctor.js"),
      STAND_IN_DOCTOR,
    );

    return folder;
  }

  function composeRun(folder: string): ComposeRun {
    return JSON.parse(
      fs.readFileSync(path.join(folder, "ran.json"), "utf8"),
    ) as ComposeRun;
  }

  beforeEach(() => {
    work = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-doctor-"));
    printed = [];
    process.exitCode = undefined;
    process.env["NO_COLOR"] = "1";
    jest
      .spyOn(console, "log")
      .mockImplementation((...args: Array<unknown>): void => {
        printed.push(args.join(" "));
      });
    jest
      .spyOn(console, "error")
      .mockImplementation((...args: Array<unknown>): void => {
        printed.push(args.join(" "));
      });
    exitSpy = jest
      .spyOn(process, "exit")
      .mockImplementation((() => {}) as () => never);
  });

  afterEach(() => {
    process.exitCode = undefined;
    process.env["PATH"] = originalPath;
    delete process.env["NO_COLOR"];
    delete process.env["STAND_IN_KUBECTL_CALLS"];
    fs.rmSync(work, { recursive: true, force: true });
    jest.restoreAllMocks();
  });

  describe("--compose", () => {
    it("runs npm run doctor's checks of the folder given, in that folder, with the options given, and exits with its code", async () => {
      const folder: string = composeFolder();

      await runCli([
        "doctor",
        "--compose",
        folder,
        "--logs",
        "--since",
        "6h",
        "--fix",
      ]);

      expect(composeRun(folder)).toEqual({
        argv: ["--logs", "--fix", "--since", "6h"],
        cwd: fs.realpathSync(folder),
      });
      expect(process.exitCode).toBe(1);
      expect(exitSpy).not.toHaveBeenCalled();
    });

    it("passes --json on, which wins over -q as in npm run doctor", async () => {
      const folder: string = composeFolder();

      await runCli(["doctor", "--compose", folder, "-q", "--json"]);

      expect(composeRun(folder).argv).toEqual(["--json"]);
    });

    it("checks the current folder when given none", async () => {
      const folder: string = composeFolder();
      const cwd: string = process.cwd();

      process.chdir(folder);

      try {
        await runCli(["doctor", "--compose", "--all"]);
      } finally {
        process.chdir(cwd);
      }

      expect(composeRun(folder)).toEqual({
        argv: ["--all"],
        cwd: fs.realpathSync(folder),
      });
    });

    it("says a folder holds no OneUptime, as a report with --json, and exits 2", async () => {
      await runCli(["doctor", "--compose", work, "--json"]);

      const report: DoctorReport = reportPrinted();

      expect(report.tool).toBe("oneuptime-doctor");
      expect(report.target.kind).toBe("docker-compose");
      expect(report.target.folder).toBe(path.resolve(work));
      expect(idsOf(report.findings)).toEqual(["compose-folder-missing"]);
      expect(report.exitCode).toBe(2);
      expect(process.exitCode).toBe(2);
    });

    it("refuses an option of Kubernetes, in the doctor's words, and exits 2", async () => {
      const folder: string = composeFolder();

      await runCli(["doctor", "--compose", folder, "-n", "prod"]);

      expect(printed.join("\n")).toContain(
        "--namespace says what to check on Kubernetes, so it goes with oneuptime doctor --kubernetes, not --compose.",
      );
      expect(fs.existsSync(path.join(folder, "ran.json"))).toBe(false);
      expect(process.exitCode).toBe(2);
    });
  });

  describe("--kubernetes", () => {
    it("refuses npm run doctor's --fix before it asks kubectl anything, as a report with --json", async () => {
      await runCli(["doctor", "--kubernetes", "--fix", "--json"]);

      const report: DoctorReport = reportPrinted();

      expect(report.tool).toBe("oneuptime-doctor");
      expect(report.target.kind).toBe("kubernetes");
      expect(report.findings[0]?.id).toBe("doctor-option-invalid");
      expect(report.findings[0]?.title).toBe(
        "--fix is npm run doctor's, on Docker Compose, so it goes with oneuptime doctor --compose, not --kubernetes.",
      );
      expect(report.exitCode).toBe(2);
      expect(process.exitCode).toBe(2);
    });

    (process.platform === "win32" ? it.skip : it)(
      "asks kubectl with the context --context names, the CLI's global flag, as diagnose.sh does",
      async () => {
        const bin: string = path.join(work, "bin");
        const calls: string = path.join(work, "calls.txt");

        fs.mkdirSync(bin);
        fs.writeFileSync(path.join(bin, "kubectl"), STAND_IN_KUBECTL, {
          mode: 0o755,
        });
        process.env["PATH"] = `${bin}${path.delimiter}${originalPath || ""}`;
        process.env["STAND_IN_KUBECTL_CALLS"] = calls;

        await runCli([
          "doctor",
          "--kubernetes",
          "--context",
          "staging",
          "--json",
        ]);

        const report: DoctorReport = reportPrinted();

        expect(report.target.context).toBe("staging");
        expect(idsOf(report.skipped)).toEqual(["kube-context-missing"]);
        expect(report.exitCode).toBe(2);
        expect(process.exitCode).toBe(2);
        expect(fs.readFileSync(calls, "utf8")).toContain(
          JSON.stringify([
            "--context",
            "staging",
            "get",
            "--raw",
            "/version",
            "--request-timeout=10s",
          ]),
        );
      },
    );
  });

  describe("which installation it checks", () => {
    it.each(TARGETS)(
      "reads %j as %j",
      (options: DoctorCommandOptions, expected: DoctorTarget) => {
        expect(doctorTargetOf(options)).toEqual(expected);
      },
    );

    it("refuses --compose with --kubernetes as the CLI refuses a wrong command line, with exit code 1", async () => {
      await runCli(["doctor", "--compose", "--kubernetes"]);

      expect(printed.join("\n")).toContain(
        "--compose and --kubernetes check different installations: give one of them.",
      );
      expect(exitSpy).toHaveBeenCalledWith(1);
    });

    it("hands each option on in the doctors' own words", () => {
      expect(
        doctorArgvOf({
          quiet: true,
          all: true,
          since: "2d",
          namespace: "prod",
          release: "one",
          kubeContext: "gke",
          component: "nginx",
          bundle: true,
        }),
      ).toEqual([
        "--quiet",
        "--all",
        "--bundle",
        "--since",
        "2d",
        "--namespace",
        "prod",
        "--release",
        "one",
        "--context",
        "gke",
        "--component",
        "nginx",
      ]);
      expect(doctorArgvOf({ json: true, quiet: true, fix: false })).toEqual([
        "--json",
      ]);
    });
  });
});
