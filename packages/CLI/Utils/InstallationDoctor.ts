/*
 * The doctor of an installation (#12819): `oneuptime doctor --compose` and
 * `oneuptime doctor --kubernetes`.
 *
 * Its checks are the repository's Scripts/Install ones, in plain
 * JavaScript, because `npm run doctor` runs them on a Docker Compose host
 * that has nothing built. The bundle holds them (esbuild.config.js), so the
 * CLI runs them on any computer, Windows too: the Kubernetes checks with
 * kubectl alone, and the Compose checks as the installation in the folder
 * has them (Scripts/Install/OneDoctor.js). Either prints findings with the
 * same ids and levels, the same JSON with --json (DoctorReport.schema.json),
 * and exits 0 when nothing is to fix and 1 when something is. --compose
 * exits 2 only when npm run doctor could not run or finish - an option it
 * does not take included, which it refuses in its own words - and lists a
 * check of OneUptime's own that could not run without changing its code.
 * --kubernetes, as diagnose.sh, exits 2 when nothing could be checked - an
 * option it does not take included - and when nothing is to fix but a check
 * could not run: one of its own, or one of OneUptime's own (#13101).
 */

export type InstallationTarget = "compose" | "kubernetes";

// What the command line gave, besides the target.
export interface InstallationDoctorOptions {
  json?: boolean | undefined;
  quiet?: boolean | undefined;
  all?: boolean | undefined;
  logs?: boolean | undefined;
  since?: string | undefined;
  // Docker Compose's.
  fix?: boolean | undefined;
  yes?: boolean | undefined;
  bundle?: boolean | undefined;
  reference?: string | undefined;
  // Kubernetes'.
  namespace?: string | undefined;
  release?: string | undefined;
  kubeContext?: string | undefined;
  component?: string | undefined;
}

interface DoctorRun {
  argv: Array<string>;
  folder?: string | undefined;
}

interface OneDoctorModule {
  composeDoctor: (given: DoctorRun) => Promise<number>;
  kubernetesDoctor: (given: DoctorRun) => Promise<number>;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const OneDoctor: OneDoctorModule = require("../../../Scripts/Install/OneDoctor");

// Each switch, and each option with its value, in the doctors' own words.
const SWITCHES: ReadonlyArray<[keyof InstallationDoctorOptions, string]> = [
  ["all", "--all"],
  ["logs", "--logs"],
  ["fix", "--fix"],
  ["yes", "--yes"],
  ["bundle", "--bundle"],
];

const VALUED: ReadonlyArray<[keyof InstallationDoctorOptions, string]> = [
  ["since", "--since"],
  ["reference", "--reference"],
  ["namespace", "--namespace"],
  ["release", "--release"],
  ["kubeContext", "--context"],
  ["component", "--component"],
];

/*
 * The command line of a target's doctor, from the options the CLI read:
 * every one given, so that the doctor of a target refuses one it does not
 * take, as it says, rather than the CLI dropping it. --json wins over
 * --quiet, as it does in both doctors.
 */
export function doctorArgvOf(
  options: InstallationDoctorOptions,
): Array<string> {
  const argv: Array<string> = [];

  if (options.json) {
    argv.push("--json");
  } else if (options.quiet) {
    argv.push("--quiet");
  }

  for (const [key, flag] of SWITCHES) {
    if (options[key] === true) {
      argv.push(flag);
    }
  }

  for (const [key, flag] of VALUED) {
    const value: unknown = options[key];

    if (typeof value === "string") {
      argv.push(flag, value);
    }
  }

  return argv;
}

/*
 * Runs the doctor of the target, which prints what it finds itself.
 * Resolves its exit code. folder: the Docker Compose installation's, the
 * current folder when not given.
 */
export async function runInstallationDoctor(
  target: InstallationTarget,
  options: InstallationDoctorOptions,
  folder?: string | undefined,
): Promise<number> {
  const argv: Array<string> = doctorArgvOf(options);

  if (target === "compose") {
    return await OneDoctor.composeDoctor({ argv: argv, folder: folder });
  }

  return await OneDoctor.kubernetesDoctor({ argv: argv });
}
