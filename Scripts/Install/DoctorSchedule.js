// Schedules `npm run doctor -- --report` on a Docker Compose server, so OneUptime Health hears what only the server sees (#12820).

const path = require("path");
const { MARKS } = require("./StartOutput");
const {
  DOCKER_SETTINGS,
  SCHEDULABLE_FOLDER,
  SCHEDULABLE_VALUE,
  defaultEffects,
  ran,
  readCrontab,
  saidBy,
  schedulePathOf,
  scheduledPathOf,
  shellWord,
  systemdWord,
  writeCrontab,
} = require("./BackupSchedule");
const { everyMinutesOf } = require("./HostChecksReport");

/*
 * WHY
 *
 * OneUptime Health checks OneUptime from inside, so it cannot see one of
 * its own containers restarting, the server's disk filling up, or the
 * certificate people get at HOST. `npm run doctor` sees those, but only
 * when someone runs it - usually after users complain.
 *
 * WHAT
 *
 * DOCTOR_SCHEDULE in config.env says how often npm start has the doctor
 * check this server and tell OneUptime Health what it found
 * (`npm run doctor -- --report`, HostChecksReport.js): 5m, 10m, 15m (the
 * default, and what an empty or missing setting means), 30m or 1h - or
 * off. The first of these this server has holds the schedule, as for the
 * backups (BackupSchedule.js):
 *
 *   - systemd, for npm start run as root: /etc/systemd/system/
 *     oneuptime-doctor.service and oneuptime-doctor.timer;
 *   - cron, as root: /etc/cron.d/oneuptime-doctor;
 *   - the crontab of the user npm start runs as: a block between two marker
 *     lines, which names this folder.
 *
 * Each runs `node <this folder>/Scripts/Install/Doctor.js --report --every
 * <DOCTOR_SCHEDULE> --quiet` in this folder, as the user npm start ran as,
 * with a PATH that holds the node and docker npm start found (and the
 * DOCKER_* settings it ran with). --quiet says nothing when all is well:
 * systemd keeps what it says in the journal (journalctl -u
 * oneuptime-doctor), and cron drops it. What npm start wrote it writes
 * again when the folder, the schedule, node or docker moved, and it leaves
 * anything else alone. With DOCTOR_SCHEDULE=off it removes what it
 * scheduled, and the doctor tells the server, which then no longer awaits
 * the reports.
 *
 * WHO RUNS IT
 *
 * Doctor.js, as `npm start`'s last step (`--after-start`) and with
 * `npm run doctor -- --fix`, puts the schedule in place; plain
 * `npm run doctor` says what is missing or out of date. Nothing runs off
 * Linux, or in a folder that is no installation of the repository - one
 * without the doctor or without docker-compose.yml, as a copy of config.env
 * checked elsewhere, or the throwaway copies of the install steps the tests
 * run npm start in, which would otherwise schedule a doctor in the
 * crontab of whoever runs them.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Every effect - files, commands, the platform and
 * the user - is passed in, so the tests run it without touching the server.
 */

const SCHEDULE_NAME = "oneuptime-doctor";
const SYSTEMD_DIRECTORY = "/etc/systemd/system";
const SYSTEMD_SERVICE = `${SCHEDULE_NAME}.service`;
const SYSTEMD_TIMER = `${SCHEDULE_NAME}.timer`;
const CRON_DIRECTORY = "/etc/cron.d";
const CRON_FILE = `${CRON_DIRECTORY}/${SCHEDULE_NAME}`;
const DEFAULT_SCHEDULE = "15m";

// The doctor a schedule runs, in the folder.
const DOCTOR_SCRIPT = path.join("Scripts", "Install", "Doctor.js");

// What every Docker Compose installation of the repository holds beside it.
const COMPOSE_FILE = "docker-compose.yml";

// The first line of every file npm start writes, and of its crontab block.
const WRITTEN_FOR =
  /^# Written by npm start for (.+), from DOCTOR_SCHEDULE in its config\.env\.$/;
const BLOCK_BEGIN =
  /^# BEGIN OneUptime doctor of (.+) \(npm start writes this from DOCTOR_SCHEDULE in config\.env\)$/;

// A finding, as Doctor.js prints them, with its id (DoctorFinding.js, #12821).
const { finding } = require("./DoctorFinding");

// A line npm start and --fix print for what they changed.
const changed = (text) => {
  return `  ${MARKS.ok} ${text}`;
};

// A setting's value, for a message: at most 40 characters.
const shown = (value) => {
  const text = String(value);

  return text.length > 40 ? `${text.slice(0, 40)}...` : text;
};

// Pure: how often, in words: "every 15 minutes", "every hour".
const everyWordsOf = (everyMinutes) => {
  return everyMinutes === 60 ? "every hour" : `every ${everyMinutes} minutes`;
};

/*
 * Pure: DOCTOR_SCHEDULE from config.env's settings (a Map):
 * { mode: "scheduled" | "off" | null, every ("15m"), everyMinutes,
 * problems }. One that is no schedule the doctor runs on is null - the
 * schedule is left as it is - and a problem to say.
 */
const scheduleSettingOf = (settings) => {
  const value = String(
    (settings && settings.get("DOCTOR_SCHEDULE")) || "",
  ).trim();

  if (value.toLowerCase() === "off") {
    return { mode: "off", every: null, everyMinutes: null, problems: [] };
  }

  const every = value === "" ? DEFAULT_SCHEDULE : value.toLowerCase();
  const everyMinutes = everyMinutesOf(every);

  if (everyMinutes === null) {
    return {
      mode: null,
      every: null,
      everyMinutes: null,
      problems: [
        {
          message: `DOCTOR_SCHEDULE is "${shown(value)}" in config.env, which is no schedule the doctor runs on, so npm start left its schedule as it was.`,
          fix: "Set DOCTOR_SCHEDULE to 5m, 10m, 15m, 30m or 1h (or off) in config.env, and run npm start.",
        },
      ],
    };
  }

  return {
    mode: "scheduled",
    every: every,
    everyMinutes: everyMinutes,
    problems: [],
  };
};

/*
 * Pure: what npm start writes for <folder>, for each place a schedule can be:
 * { systemd: { service, timer }, cron, crontabBlock }. `run` is
 * { folder, node, pathValue, dockerSettings: [[name, value]], home, user,
 * every, everyMinutes }.
 */
const scheduleFilesOf = (run) => {
  const writtenFor = `# Written by npm start for ${run.folder}, from DOCTOR_SCHEDULE in its config.env.`;
  const rewritten =
    "# npm start writes it again: change that setting, and run npm start.";
  const environment = [["PATH", run.pathValue]].concat(run.dockerSettings);
  const command = [
    run.node,
    path.join(run.folder, DOCTOR_SCRIPT),
    "--report",
    "--every",
    run.every,
    "--quiet",
  ];
  const cronCommand = ["cd", shellWord(run.folder), "&&"]
    .concat(
      environment.map((entry) => {
        return `${entry[0]}=${shellWord(entry[1])}`;
      }),
    )
    .concat(command.map(shellWord))
    .concat([">/dev/null", "2>&1"])
    .join(" ")
    // cron reads % as a new line: as BackupSchedule.js writes it.
    .replace(/%/g, "'\\%'");
  const when =
    run.everyMinutes === 60 ? "0 * * * *" : `*/${run.everyMinutes} * * * *`;

  return {
    systemd: {
      service: [
        writtenFor,
        rewritten,
        "[Unit]",
        `Description=OneUptime doctor (npm run doctor -- --report) of ${run.folder}`,
        "After=docker.service",
        "",
        "[Service]",
        "Type=oneshot",
        `WorkingDirectory=${run.folder}`,
        `Environment=${environment
          .concat([["HOME", run.home]])
          .map((entry) => {
            return systemdWord(`${entry[0]}=${entry[1]}`);
          })
          .join(" ")}`,
        `ExecStart=${command.map(systemdWord).join(" ")}`,
        // It exits 1 when it found something to fix: a run that did its work.
        "SuccessExitStatus=1",
        "",
      ].join("\n"),
      timer: [
        writtenFor,
        rewritten,
        "[Unit]",
        `Description=Check OneUptime (${run.folder}) ${everyWordsOf(run.everyMinutes)}, and tell OneUptime Health`,
        "",
        "[Timer]",
        `OnCalendar=${run.everyMinutes === 60 ? "hourly" : `*:0/${run.everyMinutes}`}`,
        "",
        "[Install]",
        "WantedBy=timers.target",
        "",
      ].join("\n"),
    },
    cron: [
      writtenFor,
      rewritten,
      `${when} ${run.user} ${cronCommand}`,
      "",
    ].join("\n"),
    crontabBlock: [
      `# BEGIN OneUptime doctor of ${run.folder} (npm start writes this from DOCTOR_SCHEDULE in config.env)`,
      `${when} ${cronCommand}`,
      `# END OneUptime doctor of ${run.folder}`,
    ],
  };
};

// Pure: the folder a file npm start wrote names on its first line, or null.
const writtenForOf = (text) => {
  const match = WRITTEN_FOR.exec(String(text || "").split("\n")[0]);

  return match ? match[1] : null;
};

/*
 * Pure: where the block of <folder> is in a crontab's lines:
 * { begin, end } (end inclusive), { broken: true } for a BEGIN without its
 * END, or null.
 */
const crontabBlockOf = (lines, folder) => {
  for (let index = 0; index < lines.length; index++) {
    const match = BLOCK_BEGIN.exec(lines[index]);

    if (match && match[1] === folder) {
      const end = lines.indexOf(`# END OneUptime doctor of ${folder}`, index);

      return end === -1 ? { broken: true } : { begin: index, end: end };
    }
  }

  return null;
};

const linesOfCrontab = (text) => {
  return text ? text.replace(/\n$/, "").split("\n") : [];
};

// Pure: a crontab's text with the block of <folder> put in, in place of the one it held.
const crontabWith = (text, folder, block) => {
  const lines = linesOfCrontab(text);
  const at = crontabBlockOf(lines, folder);

  if (at && !at.broken) {
    lines.splice(at.begin, at.end - at.begin + 1, ...block);
  } else {
    lines.push(...block);
  }

  return `${lines.join("\n")}\n`;
};

// Pure: a crontab's text without the block of <folder>.
const crontabWithout = (text, folder) => {
  const lines = linesOfCrontab(text);
  const at = crontabBlockOf(lines, folder);

  if (at && !at.broken) {
    lines.splice(at.begin, at.end - at.begin + 1);
  }

  return lines.length > 0 ? `${lines.join("\n")}\n` : "";
};

// Pure: the lines of the block of <folder> in a crontab's text, or null.
const crontabBlockLinesOf = (text, folder) => {
  const lines = linesOfCrontab(text);
  const at = crontabBlockOf(lines, folder);

  return at && !at.broken ? lines.slice(at.begin, at.end + 1) : null;
};

// Pure: how often a schedule npm start wrote runs the doctor, in minutes, from its text; null when it does not say.
const scheduledEveryOf = (text) => {
  const match = /--every '?([0-9]+[mh])'?(?=\s|$)/m.exec(String(text || ""));

  return match ? everyMinutesOf(match[1]) : null;
};

// Where the doctor is scheduled now: the systemd units, /etc/cron.d/oneuptime-doctor and this user's crontab.
const readPlaces = (effects, folder) => {
  const places = [];
  const service = effects.read(path.join(SYSTEMD_DIRECTORY, SYSTEMD_SERVICE));
  const timer = effects.read(path.join(SYSTEMD_DIRECTORY, SYSTEMD_TIMER));

  if (service !== null || timer !== null) {
    places.push({
      kind: "systemd",
      label: `systemd timer ${SYSTEMD_TIMER}`,
      service: service,
      timer: timer,
      folder: writtenForOf(timer) || writtenForOf(service),
    });
  }

  const cron = effects.read(CRON_FILE);

  if (cron !== null) {
    places.push({
      kind: "cron",
      label: CRON_FILE,
      text: cron,
      folder: writtenForOf(cron),
    });
  }

  const crontab = effects.hasCrontab ? readCrontab(effects, null) : null;

  if (crontab) {
    places.push({
      kind: "crontab",
      label: `the crontab of ${effects.user}`,
      user: null,
      text: crontab.text,
      error: crontab.error || null,
      block:
        crontab.text !== undefined
          ? crontabBlockLinesOf(crontab.text, folder)
          : null,
    });
  }

  return places;
};

// Whether a place holds npm start's schedule for <folder>.
const isOurs = (place, folder, effects) => {
  if (place.kind === "crontab") {
    return Boolean(place.block);
  }

  // A file npm start did not write is its operator's, and never written over.
  if (place.folder === null) {
    return false;
  }

  // Written for this folder, or for one that is gone: this one, moved.
  return (
    place.folder === folder ||
    !effects.exists(path.join(place.folder, DOCTOR_SCRIPT))
  );
};

// Whether npm start may write in a place: root writes the files, anyone a crontab it can read.
const canWrite = (place, effects) => {
  if (place.kind === "crontab") {
    return !place.error;
  }

  return effects.isRoot;
};

// The text of the schedule a place holds: the units, the cron file, or the crontab's block.
const scheduleTextOf = (place) => {
  if (place.kind === "systemd") {
    return `${place.service || ""}\n${place.timer || ""}`;
  }

  return place.kind === "cron"
    ? place.text || ""
    : (place.block || []).join("\n");
};

// Whether what a place holds is what npm start would write there now.
const isUpToDate = (place, files) => {
  if (place.kind === "systemd") {
    return (
      place.service === files.systemd.service &&
      place.timer === files.systemd.timer
    );
  }

  if (place.kind === "cron") {
    return place.text === files.cron;
  }

  return (
    Boolean(place.block) &&
    place.block.join("\n") === files.crontabBlock.join("\n")
  );
};

/*
 * Why a schedule in place is not what npm start would write now, as a
 * clause, or null when it still does what config.env asks: it checks this
 * folder, as often as DOCTOR_SCHEDULE says, with a PATH that finds docker
 * and node. A schedule another user's npm start wrote differs in its HOME
 * and PATH, and is no less right for it.
 */
const outOfDateWhy = (place, folder, wanted, effects) => {
  const text = scheduleTextOf(place);
  const every = scheduledEveryOf(text);
  const pathValue = scheduledPathOf(text);
  const missing = ["docker", "node"].filter((name) => {
    return (
      pathValue !== null &&
      !pathValue.split(":").some((entry) => {
        return entry !== "" && effects.exists(path.join(entry, name));
      })
    );
  });

  if (place.folder && place.folder !== folder) {
    return `it checks ${place.folder}, which is gone`;
  }

  if (every !== wanted.everyMinutes) {
    return every
      ? `it runs ${everyWordsOf(every)}, and DOCTOR_SCHEDULE is ${wanted.every}`
      : "an older npm start wrote it";
  }

  if (missing.length > 0) {
    return `the PATH it runs with finds no ${missing.join(" and no ")}`;
  }

  if (
    pathValue === null ||
    text.indexOf(path.join(folder, DOCTOR_SCRIPT)) === -1 ||
    text.indexOf("--report") === -1
  ) {
    return "an older npm start wrote it";
  }

  return null;
};

// What a file that could not be written or removed said: EACCES, EROFS.
const fileProblem = (error) => {
  return (error && (error.code || error.message)) || "an error";
};

// Puts npm start's schedule in a place: null when it is there, else what went wrong.
const writePlace = (place, files, folder, effects) => {
  if (place.kind === "systemd") {
    try {
      effects.write(
        path.join(SYSTEMD_DIRECTORY, SYSTEMD_SERVICE),
        files.systemd.service,
      );
      effects.write(
        path.join(SYSTEMD_DIRECTORY, SYSTEMD_TIMER),
        files.systemd.timer,
      );
    } catch (error) {
      return `${SYSTEMD_DIRECTORY} could not be written (${fileProblem(error)})`;
    }

    for (const args of [
      ["daemon-reload"],
      ["enable", SYSTEMD_TIMER],
      ["restart", SYSTEMD_TIMER],
    ]) {
      const result = effects.run("systemctl", args);

      if (!ran(result)) {
        return `systemctl ${args.join(" ")} said: ${saidBy(result)}`;
      }
    }

    return null;
  }

  if (place.kind === "cron") {
    try {
      effects.write(CRON_FILE, files.cron);
    } catch (error) {
      return `${CRON_FILE} could not be written (${fileProblem(error)})`;
    }

    return null;
  }

  const result = writeCrontab(
    effects,
    place.user,
    crontabWith(place.text, folder, files.crontabBlock),
  );

  return ran(result) ? null : `crontab said: ${saidBy(result)}`;
};

// Takes npm start's schedule out of a place: null when it is gone, else what went wrong.
const removePlace = (place, folder, effects) => {
  if (place.kind === "systemd") {
    effects.run("systemctl", ["disable", "--now", SYSTEMD_TIMER]);

    try {
      for (const name of [SYSTEMD_TIMER, SYSTEMD_SERVICE]) {
        const file = path.join(SYSTEMD_DIRECTORY, name);

        if (effects.exists(file)) {
          effects.remove(file);
        }
      }
    } catch (error) {
      return `${SYSTEMD_DIRECTORY} could not be written (${fileProblem(error)})`;
    }

    effects.run("systemctl", ["daemon-reload"]);
    return null;
  }

  if (place.kind === "cron") {
    try {
      effects.remove(CRON_FILE);
    } catch (error) {
      return `${CRON_FILE} could not be removed (${fileProblem(error)})`;
    }

    return null;
  }

  const result = writeCrontab(
    effects,
    place.user,
    crontabWithout(place.text, folder),
  );

  return ran(result) ? null : `crontab said: ${saidBy(result)}`;
};

/*
 * Whether a schedule in place runs: a systemd timer that is enabled and
 * active, or a cron daemon that runs. null when it does, else what is wrong
 * and how to fix it.
 */
const runningProblem = (place, effects) => {
  if (place.kind === "systemd") {
    const enabled = effects.run("systemctl", ["is-enabled", SYSTEMD_TIMER]);
    const active = effects.run("systemctl", ["is-active", SYSTEMD_TIMER]);

    if (!enabled || !active || enabled.error || active.error) {
      return {
        message: `Whether the ${place.label} runs could not be checked: systemctl ${saidBy(enabled && enabled.error ? enabled : active)}.`,
        fix: `Run systemctl status ${SYSTEMD_TIMER} to see it.`,
      };
    }

    if (
      String(enabled.stdout || "").trim() !== "enabled" ||
      String(active.stdout || "").trim() !== "active"
    ) {
      return {
        message: `The ${place.label} is not running (${String(enabled.stdout || "").trim() || "not enabled"}, ${String(active.stdout || "").trim() || "not active"}), so OneUptime Health does not hear what this server sees.`,
        fix: `Run sudo npm run doctor -- --fix, or sudo systemctl enable --now ${SYSTEMD_TIMER}.`,
      };
    }

    return null;
  }

  if (effects.isCronRunning() === false) {
    return {
      message: `${place.kind === "cron" ? place.label : `The schedule in ${place.label}`} runs npm run doctor -- --report, but cron does not run on this server, so it never does.`,
      fix: "Start cron (sudo service cron start, or crond), and have it start with the server.",
    };
  }

  return null;
};

/*
 * The doctor's schedule: as DOCTOR_SCHEDULE says, put in place with `apply`
 * (npm start, `npm run doctor -- --fix`), or checked without. given:
 * { folder, settings (config.env's, a Map), env, apply, effects }. Returns
 * { lines, findings, mode }: the lines say what it changed, the findings
 * what is wrong or worth knowing, and mode what DOCTOR_SCHEDULE asks -
 * "scheduled", "off", or null when it cannot be told.
 */
const scheduleDoctorUnchecked = (given) => {
  const folder = path.resolve(given.folder);
  const effects = Object.assign(defaultEffects(), given.effects || {});
  const env = given.env || {};
  const apply = Boolean(given.apply);
  const lines = [];
  const findings = [];
  const ended = (mode) => {
    return { lines: lines, findings: findings, mode: mode };
  };

  // A folder without the doctor or docker-compose.yml is no installation's: nothing to schedule.
  if (
    !effects.exists(path.join(folder, DOCTOR_SCRIPT)) ||
    !effects.exists(path.join(folder, COMPOSE_FILE))
  ) {
    return ended(null);
  }

  const wanted = scheduleSettingOf(given.settings);

  for (const problem of wanted.problems) {
    findings.push(
      finding(
        "doctor-schedule-setting-invalid",
        "warn",
        problem.message,
        problem.fix,
      ),
    );
  }

  if (wanted.mode === null) {
    return ended(null);
  }

  if (effects.platform !== "linux") {
    if (wanted.mode === "scheduled") {
      findings.push(
        finding(
          "doctor-schedule-not-linux",
          "note",
          "npm start schedules the doctor on Linux only: on this server, run npm run doctor -- --report from a scheduler of your own, so OneUptime Health hears what the server sees.",
        ),
      );
    }

    return ended(wanted.mode);
  }

  if (effects.hasCrontab === undefined) {
    effects.hasCrontab = Boolean(effects.which("crontab", env.PATH));
  }

  const places = readPlaces(effects, folder);
  const ours = places.filter((place) => {
    return isOurs(place, folder, effects);
  });

  if (wanted.mode === "off") {
    let isLeft = false;

    for (const place of ours) {
      if (apply && canWrite(place, effects)) {
        const problem = removePlace(place, folder, effects);

        if (!problem) {
          lines.push(
            changed(
              "Checks: npm run doctor -- --report is no longer scheduled: DOCTOR_SCHEDULE=off in config.env.",
            ),
          );
          continue;
        }
      }

      isLeft = true;
      findings.push(
        finding(
          "doctor-schedule-left-over",
          "warn",
          `npm run doctor -- --report is scheduled (${place.label}), although DOCTOR_SCHEDULE=off in config.env.`,
          canWrite(place, effects)
            ? "Run npm run doctor -- --fix, or npm start, to remove it."
            : "Run sudo npm run doctor -- --fix to remove it.",
        ),
      );
    }

    if (!isLeft) {
      findings.push(
        finding(
          "doctor-schedule-off",
          "note",
          "npm run doctor -- --report is not scheduled: DOCTOR_SCHEDULE=off in config.env, so OneUptime Health does not hear what only this server sees.",
        ),
      );
    }

    return ended("off");
  }

  const docker = effects.which("docker", env.PATH);
  const files = scheduleFilesOf({
    folder: folder,
    node: effects.nodePath,
    pathValue: schedulePathOf(effects.nodePath, docker),
    // Those a crontab, a shell and a unit read alike; a socket's path or an address always is.
    dockerSettings: DOCKER_SETTINGS.filter((name) => {
      const value = String(env[name] || "").trim();

      return value !== "" && SCHEDULABLE_VALUE.test(value);
    }).map((name) => {
      return [name, String(env[name]).trim()];
    }),
    home: effects.home,
    user: effects.user,
    every: wanted.every,
    everyMinutes: wanted.everyMinutes,
  });
  const runs = everyWordsOf(wanted.everyMinutes);

  if (!SCHEDULABLE_FOLDER.test(folder)) {
    findings.push(
      finding(
        "doctor-schedule-folder-unsupported",
        "warn",
        `npm run doctor -- --report cannot be scheduled for ${folder}: a schedule cannot hold some of the characters in its path.`,
        "Move OneUptime to a folder whose path has only letters, digits, spaces and . _ - /, or run npm run doctor -- --report from a scheduler of your own.",
      ),
    );
    return ended("scheduled");
  }

  let place = ours[0] || null;

  if (!place) {
    const hasSystemd = effects.exists("/run/systemd/system");
    const free = (kind) => {
      return !places.some((candidate) => {
        return candidate.kind === kind;
      });
    };
    const ownCrontab = places.filter((candidate) => {
      return candidate.kind === "crontab";
    })[0];

    if (effects.isRoot && hasSystemd && free("systemd")) {
      place = { kind: "systemd", label: `systemd timer ${SYSTEMD_TIMER}` };
    } else if (
      effects.isRoot &&
      effects.exists(CRON_DIRECTORY) &&
      free("cron")
    ) {
      place = { kind: "cron", label: CRON_FILE };
    } else if (ownCrontab && !ownCrontab.error) {
      place = ownCrontab;
    }

    if (!place) {
      findings.push(
        finding(
          "doctor-not-scheduled",
          "warn",
          ownCrontab && ownCrontab.error
            ? `Nothing runs npm run doctor -- --report on this server, and npm start could not schedule it: crontab -l said ${ownCrontab.error}.`
            : "Nothing runs npm run doctor -- --report on this server, and npm start cannot schedule it: there is no systemd it may use (as root) and no cron.",
          "Install cron (or run npm start as root), or run npm run doctor -- --report from a scheduler of your own; DOCTOR_SCHEDULE=off in config.env turns this off.",
        ),
      );
      return ended("scheduled");
    }

    if (!apply) {
      findings.push(
        finding(
          "doctor-not-scheduled",
          "warn",
          "Nothing runs npm run doctor -- --report on this server, so OneUptime Health does not hear what only the server sees: its containers, its disk and its certificate.",
          `Run npm start (or npm run doctor -- --fix) to run it ${runs}. DOCTOR_SCHEDULE=off in config.env turns this off.`,
        ),
      );
      return ended("scheduled");
    }

    const problem = writePlace(place, files, folder, effects);

    if (problem) {
      findings.push(
        finding(
          "doctor-schedule-failed",
          "warn",
          `npm run doctor -- --report could not be scheduled (${place.label}): ${problem}.`,
          "Run npm run doctor -- --fix to try again, or run npm run doctor -- --report from a scheduler of your own.",
        ),
      );
      return ended("scheduled");
    }

    lines.push(
      changed(
        `Checks: npm run doctor -- --report now runs ${runs} (${place.label}), and tells OneUptime Health what it finds. DOCTOR_SCHEDULE=off in config.env turns it off.`,
      ),
    );
  } else if (!isUpToDate(place, files)) {
    /*
     * Written again by whoever may (npm start, --fix); else only what does
     * not do what config.env asks is out of date.
     */
    const why =
      outOfDateWhy(place, folder, wanted, effects) ||
      "node or docker has moved since npm start wrote it";

    if (apply && canWrite(place, effects)) {
      const problem = writePlace(place, files, folder, effects);

      if (problem) {
        findings.push(
          finding(
            "doctor-schedule-failed",
            "warn",
            `The schedule of npm run doctor -- --report (${place.label}) could not be brought up to date: ${problem}.`,
            "Run npm run doctor -- --fix to try again.",
          ),
        );
        return ended("scheduled");
      }

      lines.push(
        changed(
          `Checks: npm run doctor -- --report now runs ${runs} (${place.label}): ${why}.`,
        ),
      );
    } else if (outOfDateWhy(place, folder, wanted, effects)) {
      findings.push(
        finding(
          "doctor-schedule-out-of-date",
          "warn",
          `The schedule of npm run doctor -- --report (${place.label}) is out of date: ${why}.`,
          canWrite(place, effects)
            ? "Run npm run doctor -- --fix, or npm start."
            : "Run sudo npm run doctor -- --fix.",
        ),
      );
      return ended("scheduled");
    }
  }

  // Scheduled twice: npm start's in more than one place.
  for (const extra of ours.slice(1)) {
    if (
      apply &&
      canWrite(extra, effects) &&
      !removePlace(extra, folder, effects)
    ) {
      lines.push(
        changed(
          `Checks: npm run doctor -- --report was scheduled twice; the one in ${extra.label} was removed.`,
        ),
      );
    } else {
      findings.push(
        finding(
          "doctor-schedule-twice",
          "warn",
          `npm run doctor -- --report is scheduled twice: in ${place.label} and in ${extra.label}.`,
          canWrite(extra, effects)
            ? "Run npm run doctor -- --fix to keep one."
            : "Run sudo npm run doctor -- --fix to keep one.",
        ),
      );
    }
  }

  // Whether it runs: the timer on (npm start turns it on again), cron running.
  if (apply && place.kind === "systemd" && canWrite(place, effects)) {
    const enabled = effects.run("systemctl", ["is-enabled", SYSTEMD_TIMER]);
    const active = effects.run("systemctl", ["is-active", SYSTEMD_TIMER]);

    if (
      enabled &&
      !enabled.error &&
      active &&
      !active.error &&
      (String(enabled.stdout || "").trim() !== "enabled" ||
        String(active.stdout || "").trim() !== "active") &&
      ran(effects.run("systemctl", ["enable", "--now", SYSTEMD_TIMER]))
    ) {
      lines.push(
        changed(
          `Checks: the ${place.label} was off, and is on again: npm run doctor -- --report runs ${runs}.`,
        ),
      );
    }
  }

  const notRunning = runningProblem(place, effects);

  findings.push(
    notRunning
      ? finding(
          "doctor-schedule-not-running",
          "warn",
          notRunning.message,
          notRunning.fix,
        )
      : finding(
          "doctor-scheduled",
          "ok",
          `npm run doctor -- --report runs ${runs} (${place.label}), and tells OneUptime Health what it finds.`,
        ),
  );

  return ended("scheduled");
};

// The doctor's schedule, as scheduleDoctorUnchecked; an error is a finding, never the end of npm start.
const scheduleDoctor = (given) => {
  try {
    return scheduleDoctorUnchecked(given || {});
  } catch (error) {
    return {
      lines: [],
      findings: [
        finding(
          "doctor-schedule-unchecked",
          "warn",
          `The schedule of npm run doctor -- --report could not be checked (${(error && error.message) || error}).`,
          "Run npm run doctor -- --fix to try again.",
        ),
      ],
      mode: null,
    };
  }
};

module.exports = {
  CRON_FILE,
  DEFAULT_SCHEDULE,
  SCHEDULE_NAME,
  SYSTEMD_SERVICE,
  SYSTEMD_TIMER,
  crontabWith,
  crontabWithout,
  scheduleDoctor,
  scheduleFilesOf,
  scheduleSettingOf,
  scheduledEveryOf,
  writtenForOf,
};
