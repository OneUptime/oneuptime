/*
 * The doctor `oneuptime doctor` runs for a target (#12819): the CLI's way
 * into the one doctor of each, on any computer.
 *
 *   --compose [folder]  `npm run doctor`'s checks (Doctor.js), as the
 *                       installation in that folder has them: the folder's
 *                       own Scripts/Install/Doctor.js, run with this Node.js
 *                       in the folder, so the doctor is always the one of
 *                       the release installed there. Its output, JSON and
 *                       exit code are npm run doctor's.
 *   --kubernetes        KubernetesDoctor.js, which the CLI's bundle holds.
 *
 * Both print findings of the same shape - ids, levels, fix lines - and the
 * same JSON (DoctorReport.js), and exit 0 when nothing is to fix and 1 when
 * something is. They exit 2 on different things. npm run doctor exits 2
 * only when it could not run or finish (an option it does not take, a
 * support bundle it could not write, an error of its own): it lists a check
 * of OneUptime's own that could not run, and that leaves its code alone.
 * KubernetesDoctor.js, as diagnose.sh, exits 2 when nothing could be
 * checked, and when nothing is to fix but a check could not run: one of
 * its own, or one of OneUptime's own (#13101). A run refused here, for an
 * option of the other target or a folder with no OneUptime in it, ends as
 * theirs do: its finding, or with --json the report of it, and exit 2.
 *
 * CommonJS with no dependencies but its neighbours, as the other install
 * scripts.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { finding } = require("./DoctorFinding");
const { doctorReportOf, quietLinesOf } = require("./DoctorReport");
const { linesOf } = require("./DoctorOutput");
const KubernetesDoctor = require("./KubernetesDoctor");

// Where an installation keeps npm run doctor's checks, from its folder.
const COMPOSE_DOCTOR_FILE = path.join("Scripts", "Install", "Doctor.js");

// The options of the Kubernetes doctor alone: npm run doctor would not read them.
const KUBERNETES_OPTIONS = [
  "-n",
  "--namespace",
  "-r",
  "--release",
  "--context",
  "--kube-context",
  "--component",
];

// What a run that checks nothing ends with.
const NOTHING_CHECKED = "Nothing could be checked.";

/*
 * A run that stops before its checks, on this finding: printed as the
 * doctors print one, the report of it with --json, and exit 2.
 */
const refused = (entry, given, target) => {
  const argv = given.argv || [];
  const say = given.log || console.log;

  if (argv.indexOf("--json") !== -1) {
    say(
      JSON.stringify(
        doctorReportOf({
          tool: "oneuptime-doctor",
          checkedAt: given.now || new Date(),
          target: target,
          findings: [entry],
          answer: null,
          summary: NOTHING_CHECKED,
          exitCode: 2,
        }),
        null,
        2,
      ),
    );
  } else if (argv.indexOf("--quiet") !== -1) {
    say(quietLinesOf([entry], NOTHING_CHECKED, linesOf).join("\n"));
  } else {
    say(linesOf(entry).join("\n"));
    say("");
    say(NOTHING_CHECKED);
  }

  return Promise.resolve(2);
};

/*
 * npm run doctor's checks of the installation in `folder`, with `argv` its
 * options (--json, --quiet, --logs, --fix, ...). Resolves its exit code.
 * given: { folder, argv, log, now, spawn (spawnSync's signature) }.
 */
const composeDoctor = (given) => {
  const folder = path.resolve(given.folder || process.cwd());
  const argv = given.argv || [];
  const say = given.log || console.log;
  const doctorFile = path.join(folder, COMPOSE_DOCTOR_FILE);
  const target = { kind: "docker-compose", folder: folder };
  const misplaced = argv.filter((argument) => {
    return KUBERNETES_OPTIONS.indexOf(String(argument).split("=")[0]) !== -1;
  })[0];

  if (misplaced) {
    return refused(
      finding(
        "doctor-option-invalid",
        "fix",
        `${misplaced.split("=")[0]} says what to check on Kubernetes, so it goes with oneuptime doctor --kubernetes, not --compose.`,
        "Run oneuptime doctor --compose without it, or oneuptime doctor --kubernetes with it.",
      ),
      given,
      target,
    );
  }

  if (!fs.existsSync(doctorFile)) {
    return refused(
      finding(
        "compose-folder-missing",
        "fix",
        `${folder} holds no OneUptime installed with Docker Compose: it has no ${COMPOSE_DOCTOR_FILE.split(path.sep).join("/")}.`,
        "Run oneuptime doctor --compose with the folder OneUptime was installed in, where its config.env is, such as oneuptime doctor --compose /opt/oneuptime, or run it in that folder.",
      ),
      given,
      target,
    );
  }

  // Its own output, as it prints it: in a terminal, in colour, asking before each fix.
  const result = (given.spawn || spawnSync)(
    process.execPath,
    [doctorFile].concat(argv),
    { cwd: folder, env: process.env, stdio: "inherit" },
  );

  if (result.error || typeof result.status !== "number") {
    say(
      `The doctor in ${folder} could not run (${result.error ? result.error.message : `it stopped on ${result.signal}`}).`,
    );
    return Promise.resolve(2);
  }

  return Promise.resolve(result.status);
};

// The doctor of a Helm release, from this computer, with `argv` its options.
const kubernetesDoctor = (given) => {
  return KubernetesDoctor.run({
    argv: given.argv || [],
    log: given.log,
    now: given.now,
  });
};

module.exports = {
  COMPOSE_DOCTOR_FILE,
  KUBERNETES_OPTIONS,
  composeDoctor,
  kubernetesDoctor,
};
