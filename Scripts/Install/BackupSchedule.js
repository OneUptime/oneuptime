// Schedules `npm run backup` every night on a Docker Compose server (#12897).

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const { MARKS } = require("./StartOutput");

/*
 * WHY
 *
 * On Docker Compose, nothing backed OneUptime up until its operator wrote a
 * cron job, and the obvious one failed: backup.sh read config.env and wrote
 * ./Backups relative to the folder it was started in, and cron starts in
 * $HOME. The installer said "Tip: schedule daily backups" once; most servers
 * had no backup, or one that never ran, and a lost disk lost every monitor,
 * incident, status page and user.
 *
 * WHAT
 *
 * BACKUP_SCHEDULE in config.env says whether npm start schedules
 * `npm run backup`: daily (the default, and what an empty or missing setting
 * means) or off. BACKUP_AT is when: HH:MM, in this server's time zone, 03:00
 * by default. The first of these this server has holds the schedule:
 *
 *   - systemd, for npm start run as root: /etc/systemd/system/
 *     oneuptime-backup.service and oneuptime-backup.timer, Persistent=true so
 *     that a night the server was off is backed up once it is back;
 *   - cron, as root: /etc/cron.d/oneuptime-backup;
 *   - the crontab of the user npm start runs as: a block between two marker
 *     lines, which names this folder.
 *
 * Each runs `bash <this folder>/backup.sh --scheduled` as the user npm start
 * ran as, with a PATH that holds the node and docker npm start found (and
 * the DOCKER_* settings it ran with), and backup.sh writes what it did to
 * backup.log in the backup folder. What npm start wrote it writes again when
 * the folder, the time, node or docker moved, and it leaves anything else
 * alone. It schedules nothing, and removes what it scheduled before:
 *
 *   - with BACKUP_SCHEDULE=off;
 *   - while the Enterprise Edition's scheduled backups are on, which the
 *     server says in its answer to the doctor (areScheduledBackupsOn): the
 *     server is backed up already, and twice would fill the disk;
 *   - when a cron job of the operator's own runs backup.sh or
 *     `npm run backup` in this folder, as the guide used to ask.
 *
 * WHO RUNS IT
 *
 * Doctor.js, as `npm start`'s last step (`--after-start`) and with
 * `npm run doctor -- --fix`, puts the schedule in place; plain
 * `npm run doctor` says what is missing or out of date. `npm run update`
 * ends with npm start. Nothing runs off Linux, or in a folder without
 * backup.sh (a copy of config.env checked elsewhere, the tests' folders).
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Every effect - files, commands, the platform and
 * the user - is passed in, so the tests run it without touching the server.
 */

const SCHEDULE_NAME = "oneuptime-backup";
const SYSTEMD_DIRECTORY = "/etc/systemd/system";
const SYSTEMD_SERVICE = `${SCHEDULE_NAME}.service`;
const SYSTEMD_TIMER = `${SCHEDULE_NAME}.timer`;
const CRON_DIRECTORY = "/etc/cron.d";
const CRON_FILE = `${CRON_DIRECTORY}/${SCHEDULE_NAME}`;
const DEFAULT_TIME = "03:00";
const COMMAND_TIMEOUT_MS = 30 * 1000;

// The settings Docker's CLI reads, which a scheduled run needs to reach the Docker npm start reached.
const DOCKER_SETTINGS = [
  "DOCKER_HOST",
  "DOCKER_CONTEXT",
  "DOCKER_CONFIG",
  "DOCKER_CERT_PATH",
  "DOCKER_TLS_VERIFY",
];

// Where a scheduled run looks for its commands after node's and docker's folders.
const SYSTEM_PATH = [
  "/usr/local/sbin",
  "/usr/local/bin",
  "/usr/sbin",
  "/usr/bin",
  "/sbin",
  "/bin",
];

/*
 * A folder a schedule can name: a path with no quote, $, %, backslash or
 * control character in it, which a crontab, a shell and a systemd unit all
 * read the same way.
 */
const SCHEDULABLE_FOLDER = /^\/[A-Za-z0-9 ._@+,~:=/-]*$/;
const SCHEDULABLE_VALUE = /^[A-Za-z0-9._@+,~:=/-]+$/;

// The first line of every file npm start writes, and of its crontab block.
const WRITTEN_FOR =
  /^# Written by npm start for (.+), from BACKUP_SCHEDULE and BACKUP_AT in its config\.env\.$/;
const BLOCK_BEGIN =
  /^# BEGIN OneUptime backup of (.+) \(npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config\.env\)$/;

// A finding, as Doctor.js prints them, with its id (DoctorFinding.js, #12821).
const { finding } = require("./DoctorFinding");

// A line npm start and --fix print for what they changed.
const changed = (text) => {
  return `  ${MARKS.ok} ${text}`;
};

// HH:MM, or 3:00: { hour, minute, text: "03:00" }, or null when it is not a time of day.
const timeOf = (value) => {
  const match = /^([01]?[0-9]|2[0-3]):([0-5][0-9])$/.exec(String(value || ""));

  if (!match) {
    return null;
  }

  const hour = Number(match[1]);
  const minute = Number(match[2]);

  return {
    hour: hour,
    minute: minute,
    text: `${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}`,
  };
};

// A setting's value, or what a command said, for a message: at most <limit> characters.
const shown = (value, limit) => {
  const text = String(value);
  const most = limit || 40;

  return text.length > most ? `${text.slice(0, most)}...` : text;
};

/*
 * Pure: BACKUP_SCHEDULE and BACKUP_AT from config.env's settings (a Map):
 * { mode: "daily" | "off" | null, time, problems }. A BACKUP_SCHEDULE that
 * is neither daily nor off is null - the schedule is left as it is - and a
 * BACKUP_AT that is no time of day is 03:00; each is a problem to say.
 */
const scheduleSettingsOf = (settings) => {
  const read = (name) => {
    return String((settings && settings.get(name)) || "").trim();
  };
  const schedule = read("BACKUP_SCHEDULE");
  const at = read("BACKUP_AT");
  const problems = [];
  let mode = "daily";

  if (schedule.toLowerCase() === "off") {
    mode = "off";
  } else if (schedule !== "" && schedule.toLowerCase() !== "daily") {
    mode = null;
    problems.push({
      message: `BACKUP_SCHEDULE is "${shown(schedule)}" in config.env, which is neither daily nor off, so npm start left the backup schedule as it was.`,
      fix: "Set BACKUP_SCHEDULE=daily (or off) in config.env, and run npm start.",
    });
  }

  let time = timeOf(at || DEFAULT_TIME);

  if (!time) {
    problems.push({
      message: `BACKUP_AT is "${shown(at)}" in config.env, which is no time of day, so backups run at ${DEFAULT_TIME}.`,
      fix: "Set BACKUP_AT to a time such as 03:00 in config.env, and run npm start.",
    });
    time = timeOf(DEFAULT_TIME);
  }

  return { mode: mode, time: time, problems: problems };
};

// Pure: the backup folder backup.sh writes to, and backup.log in it, as backup.sh resolves DATABASE_BACKUP_DIRECTORY.
const backupFolderOf = (folder, settings, exists) => {
  const directory =
    String(
      (settings && settings.get("DATABASE_BACKUP_DIRECTORY")) || "",
    ).trim() || "./Backups";

  if (directory === "/Backups" && !exists("/Backups")) {
    return path.join(folder, "Backups");
  }

  return path.isAbsolute(directory) ? directory : path.join(folder, directory);
};

// A word for /bin/sh: as it is when it needs no quotes, else in single quotes.
const shellWord = (value) => {
  return /^[A-Za-z0-9_@+=:,./-]+$/.test(value)
    ? value
    : `'${String(value).replace(/'/g, "'\"'\"'")}'`;
};

// A word for a systemd unit's ExecStart= or Environment=: in double quotes when it has a space.
const systemdWord = (value) => {
  return / /.test(value) ? `"${value}"` : value;
};

// Pure: the PATH a scheduled run gets, node's and docker's folders first.
const schedulePathOf = (nodePath, dockerPath) => {
  const folders = [];

  for (const binary of [nodePath, dockerPath]) {
    if (binary && path.isAbsolute(binary)) {
      folders.push(path.dirname(binary));
    }
  }

  return folders
    .concat(SYSTEM_PATH)
    .filter((folder, index, all) => {
      return all.indexOf(folder) === index;
    })
    .join(":");
};

/*
 * Pure: what npm start writes for <folder>, for each place a schedule can be:
 * { systemd: { service, timer }, cron, crontabBlock }. `run` is
 * { folder, bash, pathValue, dockerSettings: [[name, value]], home, user,
 * time }.
 */
const scheduleFilesOf = (run) => {
  const script = path.join(run.folder, "backup.sh");
  const writtenFor = `# Written by npm start for ${run.folder}, from BACKUP_SCHEDULE and BACKUP_AT in its config.env.`;
  const rewritten =
    "# npm start writes it again: change those settings, and run npm start.";
  const environment = [["PATH", run.pathValue]].concat(run.dockerSettings);
  const cronCommand = environment
    .map((entry) => {
      return `${entry[0]}=${shellWord(entry[1])}`;
    })
    .concat([shellWord(run.bash), shellWord(script), "--scheduled"])
    .join(" ")
    /*
     * cron reads % as a new line: \% is a %. A % here is always inside a
     * word shellWord quoted, so its quote is closed around the \%: a
     * backslash of the word then never stands before it, where cron would
     * read the two as \ and end the command at the %.
     */
    .replace(/%/g, "'\\%'");
  const when = `${run.time.minute} ${run.time.hour} * * *`;

  return {
    systemd: {
      service: [
        writtenFor,
        rewritten,
        "[Unit]",
        `Description=OneUptime backup (npm run backup) of ${run.folder}`,
        "After=docker.service",
        "",
        "[Service]",
        "Type=oneshot",
        `Environment=${environment
          .concat([["HOME", run.home]])
          .map((entry) => {
            return systemdWord(`${entry[0]}=${entry[1]}`);
          })
          .join(" ")}`,
        `ExecStart=${systemdWord(run.bash)} ${systemdWord(script)} --scheduled`,
        "",
      ].join("\n"),
      timer: [
        writtenFor,
        rewritten,
        "[Unit]",
        `Description=Back up OneUptime (${run.folder}) every day at ${run.time.text}`,
        "",
        "[Timer]",
        `OnCalendar=*-*-* ${run.time.text}:00`,
        "Persistent=true",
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
      `# BEGIN OneUptime backup of ${run.folder} (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)`,
      `${when} ${cronCommand}`,
      `# END OneUptime backup of ${run.folder}`,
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
      const end = lines.indexOf(`# END OneUptime backup of ${folder}`, index);

      return end === -1 ? { broken: true } : { begin: index, end: end };
    }
  }

  return null;
};

// Pure: a crontab's text with the block of <folder> put in, in place of the one it held.
const crontabWith = (text, folder, block) => {
  const lines = text ? text.replace(/\n$/, "").split("\n") : [];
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
  const lines = text ? text.replace(/\n$/, "").split("\n") : [];
  const at = crontabBlockOf(lines, folder);

  if (at && !at.broken) {
    lines.splice(at.begin, at.end - at.begin + 1);
  }

  return lines.length > 0 ? `${lines.join("\n")}\n` : "";
};

// Pure: the lines of the block of <folder> in a crontab's text, or null.
const crontabBlockLinesOf = (text, folder) => {
  const lines = text ? text.replace(/\n$/, "").split("\n") : [];
  const at = crontabBlockOf(lines, folder);

  return at && !at.broken ? lines.slice(at.begin, at.end + 1) : null;
};

// Pure: a crontab's text without every block npm start wrote, for any folder.
const withoutBlocks = (text) => {
  const kept = [];
  let inBlock = false;

  for (const line of String(text || "").split("\n")) {
    if (BLOCK_BEGIN.test(line)) {
      inBlock = true;
    } else if (inBlock && line.indexOf("# END OneUptime backup of ") === 0) {
      inBlock = false;
    } else if (!inBlock) {
      kept.push(line);
    }
  }

  return kept.join("\n");
};

const escapeRegExp = (text) => {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
};

/*
 * Pure: the first line of a crontab's text that is a job of its operator's
 * own backing up <folder>: it runs backup.sh or `npm run backup`, and names
 * the folder - its path, or its path from the home folder (~/oneuptime,
 * $HOME/oneuptime, or `cd oneuptime`, as cron starts in the home folder).
 * Comments, settings and npm start's own blocks are not jobs.
 */
const ownCronJobOf = (text, folder, home) => {
  const names = [folder];
  const relative = home ? path.relative(home, folder) : "";
  const isUnderHome =
    Boolean(relative) &&
    relative.indexOf("..") !== 0 &&
    !path.isAbsolute(relative);

  if (isUnderHome) {
    names.push(`~/${relative}`, `$HOME/${relative}`, `\${HOME}/${relative}`);
  }

  const namesFolder = new RegExp(
    `(?:^|[\\s'"=;&|(])(?:${names.map(escapeRegExp).join("|")}|cd\\s+['"]?${escapeRegExp(isUnderHome ? relative : folder)})(?=$|[\\s'"/;&|)])`,
  );

  for (const raw of withoutBlocks(text).split("\n")) {
    const line = raw.trim();

    if (
      !line ||
      line.charAt(0) === "#" ||
      /^[A-Za-z_][A-Za-z0-9_]*\s*=/.test(line)
    ) {
      continue;
    }

    if (
      /backup\.sh|npm\s+(?:run|run-script)\s+backup\b/.test(line) &&
      namesFolder.test(line)
    ) {
      return line;
    }
  }

  return null;
};

// The time a schedule npm start wrote runs at, from its text: "03:00", or null.
const scheduledTimeOf = (text) => {
  const calendar = /^OnCalendar=\*-\*-\* (\d{2}):(\d{2}):00$/m.exec(text || "");

  if (calendar) {
    return `${calendar[1]}:${calendar[2]}`;
  }

  const cron = /^(\d{1,2}) (\d{1,2}) \* \* \* /m.exec(text || "");

  return cron
    ? `${cron[2].padStart(2, "0")}:${cron[1].padStart(2, "0")}`
    : null;
};

// Pure: the PATH a schedule npm start wrote runs with, from its text, or null.
const scheduledPathOf = (text) => {
  const match = /(?:^Environment=|\s)PATH=('?)([^'\s]+)\1(?=\s|$)/m.exec(
    String(text || ""),
  );

  return match ? match[2] : null;
};

// Whether an executable file is at a path.
const isExecutable = (file) => {
  try {
    fs.accessSync(file, fs.constants.X_OK);
    return fs.statSync(file).isFile();
  } catch (_error) {
    return false;
  }
};

// A command's path on a PATH, or null.
const whichOf = (name, pathValue) => {
  for (const folder of String(pathValue || "").split(":")) {
    if (folder && isExecutable(path.join(folder, name))) {
      return path.join(folder, name);
    }
  }

  return null;
};

/*
 * Whether a cron daemon runs on this server, from /proc: true, false, or null
 * when /proc cannot say (another system, no permission).
 */
const defaultIsCronRunning = () => {
  let entries;

  try {
    entries = fs.readdirSync("/proc");
  } catch (_error) {
    return null;
  }

  let readAny = false;

  for (const entry of entries) {
    if (!/^\d+$/.test(entry)) {
      continue;
    }

    try {
      const name = fs.readFileSync(`/proc/${entry}/comm`, "utf8").trim();
      readAny = true;

      if (/^(cron|crond|fcron|dcron|cronie)$/.test(name)) {
        return true;
      }

      if (
        name === "busybox" &&
        fs.readFileSync(`/proc/${entry}/cmdline`, "utf8").indexOf("crond") !==
          -1
      ) {
        return true;
      }
    } catch (_error) {
      // The process ended, or is not ours to read.
    }
  }

  return readAny ? false : null;
};

// The effects of the real server. Every one can be replaced (the tests replace them all).
const defaultEffects = () => {
  let user = "root";
  let home = "/root";

  try {
    const info = os.userInfo();
    user = info.username;
    home = info.homedir;
  } catch (_error) {
    // No passwd entry for this uid: root's names, which only the files of root use.
  }

  return {
    platform: process.platform,
    isRoot: typeof process.getuid === "function" && process.getuid() === 0,
    user: user,
    home: home,
    nodePath: process.execPath,
    exists: (file) => {
      return fs.existsSync(file);
    },
    read: (file) => {
      try {
        return fs.readFileSync(file, "utf8");
      } catch (_error) {
        return null;
      }
    },
    list: (folder) => {
      try {
        return fs.readdirSync(folder);
      } catch (_error) {
        return [];
      }
    },
    write: (file, text) => {
      fs.writeFileSync(file, text, { mode: 0o644 });
      fs.chmodSync(file, 0o644);
    },
    remove: (file) => {
      fs.unlinkSync(file);
    },
    which: whichOf,
    run: (command, args, input) => {
      return spawnSync(command, args, {
        encoding: "utf8",
        input: input === undefined ? "" : input,
        stdio: ["pipe", "pipe", "pipe"],
        timeout: COMMAND_TIMEOUT_MS,
      });
    },
    isCronRunning: defaultIsCronRunning,
  };
};

// A command's result: whether it ran and exited 0.
const ran = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

// What a command that failed said, in one short line.
const saidBy = (result) => {
  if (!result) {
    return "no answer";
  }

  if (result.error) {
    return result.error.code || result.error.message || "could not run";
  }

  const text = `${result.stderr || ""} ${result.stdout || ""}`
    .replace(/\s+/g, " ")
    .trim();

  return text ? shown(text, 160).replace(/\.+$/, "") : `exit ${result.status}`;
};

/*
 * The crontab of <user> (or of the user this runs as): { text } - "" when
 * there is none - or { error } when it cannot be read, which nothing is ever
 * written over.
 */
const readCrontab = (effects, user) => {
  const result = effects.run("crontab", user ? ["-l", "-u", user] : ["-l"]);

  if (ran(result)) {
    return { text: result.stdout || "" };
  }

  if (
    result &&
    !result.error &&
    /no crontab for/i.test(`${result.stderr || ""}${result.stdout || ""}`)
  ) {
    return { text: "" };
  }

  return { error: saidBy(result) };
};

const writeCrontab = (effects, user, text) => {
  return effects.run("crontab", user ? ["-u", user, "-"] : ["-"], text);
};

/*
 * Where this folder's backups are scheduled now, and what else is: the
 * systemd units, /etc/cron.d/oneuptime-backup and the crontabs this user
 * may read - its own, and as root that of the user sudo ran it for.
 */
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

  const crontabUsers = [null];
  const sudoUser = String(effects.sudoUser || "").trim();

  if (effects.isRoot && sudoUser && sudoUser !== "root") {
    crontabUsers.push(sudoUser);
  }

  for (const user of crontabUsers) {
    const crontab = effects.hasCrontab ? readCrontab(effects, user) : null;

    if (crontab) {
      places.push({
        kind: "crontab",
        label: `the crontab of ${user || effects.user}`,
        user: user,
        text: crontab.text,
        error: crontab.error || null,
        block:
          crontab.text !== undefined
            ? crontabBlockLinesOf(crontab.text, folder)
            : null,
      });
    }
  }

  return places;
};

/*
 * The operator's own cron job backing up <folder>, wherever this user may
 * read one: { where, line }, or null.
 */
const ownCronJob = (effects, places, folder) => {
  const sources = [];

  for (const place of places) {
    if (place.kind === "crontab" && place.text) {
      sources.push({ where: place.label, text: place.text });
    }
  }

  const etcCrontab = effects.read("/etc/crontab");

  if (etcCrontab) {
    sources.push({ where: "/etc/crontab", text: etcCrontab });
  }

  // Every file in /etc/cron.d but the one npm start wrote.
  for (const name of effects.list(CRON_DIRECTORY)) {
    const text = effects.read(path.join(CRON_DIRECTORY, name));

    if (text && !(name === SCHEDULE_NAME && writtenForOf(text) !== null)) {
      sources.push({ where: path.join(CRON_DIRECTORY, name), text: text });
    }
  }

  // The other users' crontabs, which only root may read.
  if (effects.isRoot) {
    for (const spool of ["/var/spool/cron/crontabs", "/var/spool/cron"]) {
      for (const name of effects.list(spool)) {
        const text = effects.read(path.join(spool, name));

        if (text) {
          sources.push({ where: `the crontab of ${name}`, text: text });
        }
      }
    }
  }

  for (const source of sources) {
    const line = ownCronJobOf(source.text, folder, effects.home);

    if (line) {
      return { where: source.where, line: line };
    }
  }

  // A systemd unit of the operator's own under npm start's name, which runs this folder's backup.
  for (const place of places) {
    const units = `${place.service || ""}\n${place.timer || ""}`;

    if (
      place.kind === "systemd" &&
      place.folder === null &&
      units.indexOf(folder) !== -1 &&
      /backup\.sh|npm\s+run\s+backup/.test(units)
    ) {
      return { where: place.label, line: "" };
    }
  }

  return null;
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
    !effects.exists(path.join(place.folder, "backup.sh"))
  );
};

// Whether npm start may write in a place: root writes the files, anyone a crontab it can read.
const canWrite = (place, effects) => {
  if (place.kind === "crontab") {
    return !place.error;
  }

  return effects.isRoot;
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

// The text of the schedule a place holds: the units, the cron file, or the crontab's block.
const scheduleTextOf = (place) => {
  if (place.kind === "systemd") {
    return `${place.service || ""}\n${place.timer || ""}`;
  }

  return place.kind === "cron"
    ? place.text || ""
    : (place.block || []).join("\n");
};

/*
 * Why a schedule in place is not what npm start would write now, as a
 * clause, or null when it still does what config.env asks: it backs up this
 * folder, at BACKUP_AT, with a PATH that finds docker and node. A schedule
 * another user's npm start wrote differs in its HOME and PATH, and is no
 * less right for it.
 */
const outOfDateWhy = (place, folder, wanted, effects) => {
  const text = scheduleTextOf(place);
  const scheduledAt = scheduledTimeOf(text);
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
    return `it backs up ${place.folder}, which is gone`;
  }

  if (scheduledAt !== wanted.time.text) {
    return scheduledAt
      ? `it runs at ${scheduledAt}, and BACKUP_AT is ${wanted.time.text}`
      : "an older npm start wrote it";
  }

  if (missing.length > 0) {
    return `the PATH it runs with finds no ${missing.join(" and no ")}`;
  }

  if (
    pathValue === null ||
    text.indexOf(path.join(folder, "backup.sh")) === -1 ||
    text.indexOf("--scheduled") === -1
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
const writePlace = (place, files, effects) => {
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
    crontabWith(place.text, place.folderOf, files.crontabBlock),
  );

  return ran(result) ? null : `crontab said: ${saidBy(result)}`;
};

// Takes npm start's schedule out of a place: null when it is gone, else what went wrong.
const removePlace = (place, effects) => {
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
    crontabWithout(place.text, place.folderOf),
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

    if (
      (enabled && enabled.error) ||
      (active && active.error) ||
      !enabled ||
      !active
    ) {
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
        message: `The ${place.label} is not running (${String(enabled.stdout || "").trim() || "not enabled"}, ${String(active.stdout || "").trim() || "not active"}), so npm run backup does not run.`,
        fix: `Run sudo npm run doctor -- --fix, or sudo systemctl enable --now ${SYSTEMD_TIMER}.`,
      };
    }

    return null;
  }

  if (effects.isCronRunning() === false) {
    return {
      message: `${place.kind === "cron" ? place.label : `The schedule in ${place.label}`} runs npm run backup, but cron does not run on this server, so it never does.`,
      fix: "Start cron (sudo service cron start, or crond), and have it start with the server.",
    };
  }

  return null;
};

/*
 * The backup schedule: as BACKUP_SCHEDULE and BACKUP_AT say, put in place
 * with `apply` (npm start, `npm run doctor -- --fix`), or checked without.
 * given: { folder, settings (config.env's, a Map), env, apply,
 * areScheduledBackupsOn (the server's answer: true, false, or null and
 * undefined when it could not be asked), effects }. Returns { lines, findings }:
 * the lines say what it changed, the findings what is wrong or worth knowing.
 */
const scheduleBackupsUnchecked = (given) => {
  const folder = path.resolve(given.folder);
  const effects = Object.assign(defaultEffects(), given.effects || {});
  const env = given.env || {};
  const apply = Boolean(given.apply);
  const lines = [];
  const findings = [];

  // A folder with no backup.sh is no installation's: nothing to schedule.
  if (!effects.exists(path.join(folder, "backup.sh"))) {
    return { lines: lines, findings: findings };
  }

  const wanted = scheduleSettingsOf(given.settings);

  for (const problem of wanted.problems) {
    findings.push(
      finding(
        "backup-schedule-setting-invalid",
        "warn",
        problem.message,
        problem.fix,
      ),
    );
  }

  if (wanted.mode === null) {
    return { lines: lines, findings: findings };
  }

  if (effects.platform !== "linux") {
    findings.push(
      finding(
        "backup-schedule-not-linux",
        "note",
        "npm start schedules backups on Linux only: on this server, run npm run backup every day yourself.",
      ),
    );
    return { lines: lines, findings: findings };
  }

  if (effects.hasCrontab === undefined) {
    effects.hasCrontab = Boolean(effects.which("crontab", env.PATH));
  }

  if (effects.sudoUser === undefined) {
    effects.sudoUser = env.SUDO_USER || "";
  }

  const places = readPlaces(effects, folder).map((place) => {
    return Object.assign(place, { folderOf: folder });
  });
  const ours = places.filter((place) => {
    return isOurs(place, folder, effects);
  });
  const own = ownCronJob(effects, places, folder);

  let none = null;

  if (wanted.mode === "off") {
    none = {
      removed:
        "Backups: npm run backup is no longer scheduled: BACKUP_SCHEDULE=off in config.env.",
      kept: "npm run backup is scheduled ({where}), although BACKUP_SCHEDULE=off in config.env.",
      finding: finding(
        "backup-schedule-off",
        "note",
        "npm run backup is not scheduled: BACKUP_SCHEDULE=off in config.env. Back this server up some other way.",
      ),
    };
  } else if (given.areScheduledBackupsOn === true) {
    none = {
      removed:
        "Backups: the Enterprise Edition's scheduled backups are on, so npm run backup is no longer scheduled as well.",
      kept: "npm run backup is scheduled ({where}), and the Enterprise Edition's scheduled backups are on too, so the server is backed up twice.",
      finding: finding(
        "backup-schedule-enterprise",
        "ok",
        "The Enterprise Edition's scheduled backups are on, so npm run backup is not scheduled as well.",
      ),
    };
  } else if (own) {
    none = {
      removed: `Backups: a cron job of your own runs npm run backup (in ${own.where}), so npm start's schedule of it was removed.`,
      kept: `npm run backup is scheduled ({where}), and a cron job of your own runs it too (in ${own.where}), so the server is backed up twice.`,
      finding: finding(
        "backup-schedule-own-cron",
        "ok",
        `A cron job of your own backs this server up (in ${own.where}), so npm start schedules none.`,
      ),
    };
  }

  if (none) {
    let isLeft = false;

    for (const place of ours) {
      if (apply && canWrite(place, effects)) {
        const problem = removePlace(place, effects);

        if (!problem) {
          lines.push(changed(none.removed));
          continue;
        }
      }

      isLeft = true;
      findings.push(
        finding(
          "backup-schedule-left-over",
          "warn",
          none.kept.replace("{where}", place.label),
          canWrite(place, effects)
            ? "Run npm run doctor -- --fix, or npm start, to remove it."
            : "Run sudo npm run doctor -- --fix to remove it.",
        ),
      );
    }

    if (!isLeft) {
      findings.push(none.finding);
    }

    return { lines: lines, findings: findings };
  }

  // Daily: npm start's schedule, in one place.
  const docker = effects.which("docker", env.PATH);
  const files = scheduleFilesOf({
    folder: folder,
    bash: effects.which("bash", env.PATH) || "/bin/bash",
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
    time: wanted.time,
  });
  const runsAt = `every day at ${wanted.time.text}, this server's time`;
  const backupLog = path.join(
    backupFolderOf(folder, given.settings, effects.exists),
    "backup.log",
  );

  if (!SCHEDULABLE_FOLDER.test(folder)) {
    findings.push(
      finding(
        "backup-schedule-folder-unsupported",
        "warn",
        `npm run backup cannot be scheduled for ${folder}: a schedule cannot hold some of the characters in its path.`,
        "Move OneUptime to a folder whose path has only letters, digits, spaces and . _ - /, or run npm run backup every day yourself.",
      ),
    );
    return { lines: lines, findings: findings };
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
      return candidate.kind === "crontab" && candidate.user === null;
    })[0];

    if (effects.isRoot && hasSystemd && free("systemd")) {
      place = {
        kind: "systemd",
        label: `systemd timer ${SYSTEMD_TIMER}`,
        folderOf: folder,
      };
    } else if (
      effects.isRoot &&
      effects.exists(CRON_DIRECTORY) &&
      free("cron")
    ) {
      place = { kind: "cron", label: CRON_FILE, folderOf: folder };
    } else if (ownCrontab && !ownCrontab.error) {
      place = ownCrontab;
    }

    if (!place) {
      findings.push(
        finding(
          "backup-not-scheduled",
          "warn",
          ownCrontab && ownCrontab.error
            ? `Nothing runs npm run backup on this server, and npm start could not schedule it: crontab -l said ${ownCrontab.error}.`
            : "Nothing runs npm run backup on this server, and npm start cannot schedule it: there is no systemd it may use (as root) and no cron.",
          "Install cron (or run npm start as root), or run npm run backup every day from a scheduler of your own; BACKUP_SCHEDULE=off in config.env says you back it up another way.",
        ),
      );
      return { lines: lines, findings: findings };
    }

    if (!apply) {
      findings.push(
        finding(
          "backup-not-scheduled",
          "warn",
          "Nothing runs npm run backup on this server, so it is not backed up.",
          `Run npm run doctor -- --fix (or npm start) to run it ${runsAt}. Set BACKUP_SCHEDULE=off in config.env if you back it up another way.`,
        ),
      );
      return { lines: lines, findings: findings };
    }

    const problem = writePlace(place, files, effects);

    if (problem) {
      findings.push(
        finding(
          "backup-schedule-failed",
          "warn",
          `npm run backup could not be scheduled (${place.label}): ${problem}.`,
          "Run npm run doctor -- --fix to try again, or run npm run backup every day yourself.",
        ),
      );
      return { lines: lines, findings: findings };
    }

    lines.push(
      changed(
        `Backups: npm run backup now runs ${runsAt} (${place.label}), and writes what it did to ${backupLog}. BACKUP_SCHEDULE=off in config.env turns it off.`,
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
      const problem = writePlace(place, files, effects);

      if (problem) {
        findings.push(
          finding(
            "backup-schedule-failed",
            "warn",
            `The schedule of npm run backup (${place.label}) could not be brought up to date: ${problem}.`,
            "Run npm run doctor -- --fix to try again.",
          ),
        );
        return { lines: lines, findings: findings };
      }

      lines.push(
        changed(
          `Backups: npm run backup now runs ${runsAt} (${place.label}): ${why}.`,
        ),
      );
    } else if (outOfDateWhy(place, folder, wanted, effects)) {
      findings.push(
        finding(
          "backup-schedule-out-of-date",
          "warn",
          `The schedule of npm run backup (${place.label}) is out of date: ${why}.`,
          canWrite(place, effects)
            ? "Run npm run doctor -- --fix, or npm start."
            : "Run sudo npm run doctor -- --fix.",
        ),
      );
      return { lines: lines, findings: findings };
    }
  }

  // Scheduled twice: npm start's in more than one place.
  for (const extra of ours.slice(1)) {
    if (apply && canWrite(extra, effects) && !removePlace(extra, effects)) {
      lines.push(
        changed(
          `Backups: npm run backup was scheduled twice; the one in ${extra.label} was removed.`,
        ),
      );
    } else {
      findings.push(
        finding(
          "backup-schedule-twice",
          "warn",
          `npm run backup is scheduled twice: in ${place.label} and in ${extra.label}.`,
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
          `Backups: the ${place.label} was off, and is on again: npm run backup runs ${runsAt}.`,
        ),
      );
    }
  }

  const notRunning = runningProblem(place, effects);

  if (notRunning) {
    findings.push(
      finding(
        "backup-schedule-not-running",
        "warn",
        notRunning.message,
        notRunning.fix,
      ),
    );
  } else {
    findings.push(
      finding(
        "backup-scheduled",
        "ok",
        `npm run backup runs ${runsAt} (${place.label}).`,
      ),
    );
  }

  return { lines: lines, findings: findings };
};

// The backup schedule, as scheduleBackupsUnchecked; an error is a finding, never the end of npm start.
const scheduleBackups = (given) => {
  try {
    return scheduleBackupsUnchecked(given || {});
  } catch (error) {
    return {
      lines: [],
      findings: [
        finding(
          "backup-schedule-unchecked",
          "warn",
          `The schedule of npm run backup could not be checked (${(error && error.message) || error}).`,
          "Run npm run doctor -- --fix to try again.",
        ),
      ],
    };
  }
};

module.exports = {
  CRON_FILE,
  DEFAULT_TIME,
  SCHEDULE_NAME,
  SYSTEMD_SERVICE,
  SYSTEMD_TIMER,
  crontabWith,
  crontabWithout,
  ownCronJobOf,
  scheduleBackups,
  scheduleFilesOf,
  schedulePathOf,
  scheduleSettingsOf,
  scheduledPathOf,
  scheduledTimeOf,
  shellWord,
  timeOf,
  writtenForOf,
  // What the scheduled doctor's schedule is put in place with too (DoctorSchedule.js, #12820).
  DOCKER_SETTINGS,
  SCHEDULABLE_FOLDER,
  SCHEDULABLE_VALUE,
  defaultEffects,
  ran,
  readCrontab,
  saidBy,
  systemdWord,
  writeCrontab,
};
