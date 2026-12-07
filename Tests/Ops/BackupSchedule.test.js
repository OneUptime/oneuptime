"use strict";

/**
 * npm start schedules `npm run backup` every night (Scripts/Install/
 * BackupSchedule.js, #12897), so a Docker Compose server is backed up with
 * no cron job to write.
 *
 * Its rules, each tested here against a fake server - its files, crontab,
 * systemctl and user - so nothing on the machine running the tests changes:
 *   - BACKUP_SCHEDULE=daily (the default) puts the schedule in the first
 *     place the server has: a systemd timer as root, /etc/cron.d as root
 *     without systemd, else the user's crontab; it runs
 *     `bash <folder>/backup.sh --scheduled` at BACKUP_AT with a PATH that
 *     holds node and docker;
 *   - it is written once: a second npm start changes nothing, and a new
 *     BACKUP_AT, a moved folder or node is written over what npm start wrote;
 *   - BACKUP_SCHEDULE=off, the Enterprise Edition's scheduled backups and a
 *     cron job of the operator's own each mean none, and what npm start
 *     wrote is removed;
 *   - what npm start did not write - an operator's file under its name, the
 *     rest of a crontab, a crontab it cannot read, another installation's
 *     timer - is never written over;
 *   - `npm run doctor` without --fix only says what is missing, out of date
 *     or not running.
 */

const path = require("path");
const { spawnSync } = require("child_process");
const {
  CRON_FILE,
  crontabWith,
  crontabWithout,
  ownCronJobOf,
  scheduleBackups,
  scheduleFilesOf,
  schedulePathOf,
  scheduleSettingsOf,
  scheduledTimeOf,
  timeOf,
  writtenForOf,
} = require("../../Scripts/Install/BackupSchedule");

const FOLDER = "/opt/oneuptime";
const SERVICE = "/etc/systemd/system/oneuptime-backup.service";
const TIMER = "/etc/systemd/system/oneuptime-backup.timer";

const settingsOf = (entries) => {
  return new Map(Object.entries(entries || {}));
};

/*
 * A fake Linux server: { files } by path, { crontabs } by user (null when
 * the user has none), what systemctl answers, and every call made.
 */
const fakeServer = (state) => {
  const given = state || {};
  const files = Object.assign(
    { [`${FOLDER}/backup.sh`]: "#!/usr/bin/env bash\n" },
    given.files || {},
  );
  const folders = new Set(
    given.folders || ["/run/systemd/system", "/etc/cron.d"],
  );
  // The commands on the server, which a schedule's PATH has to find.
  const binaries = new Set(
    given.binaries || [
      "/usr/bin/docker",
      "/usr/bin/bash",
      "/home/ada/.nvm/versions/node/v24.11.0/bin/node",
    ],
  );
  const crontabs = Object.assign({ root: null, ada: null }, given.crontabs);
  const calls = [];
  const timer = Object.assign(
    { enabled: "enabled", active: "active" },
    given.timer || {},
  );
  const user = given.user || "root";

  const effects = Object.assign(
    {
      platform: "linux",
      isRoot: user === "root",
      user: user,
      home: user === "root" ? "/root" : `/home/${user}`,
      nodePath: "/home/ada/.nvm/versions/node/v24.11.0/bin/node",
      hasCrontab: true,
      sudoUser: "",
      exists: (file) => {
        return (
          Object.prototype.hasOwnProperty.call(files, file) ||
          folders.has(file) ||
          binaries.has(file)
        );
      },
      read: (file) => {
        return Object.prototype.hasOwnProperty.call(files, file)
          ? files[file]
          : null;
      },
      list: (folder) => {
        return Object.keys(files)
          .filter((file) => {
            return path.dirname(file) === folder;
          })
          .map((file) => {
            return path.basename(file);
          });
      },
      write: (file, text) => {
        if (given.readOnly) {
          const error = new Error("read-only file system");
          error.code = "EROFS";
          throw error;
        }

        calls.push(`write ${file}`);
        files[file] = text;
      },
      remove: (file) => {
        calls.push(`remove ${file}`);
        delete files[file];
      },
      which: (name) => {
        return (
          {
            docker: "/usr/bin/docker",
            bash: "/usr/bin/bash",
          }[name] || null
        );
      },
      run: (command, args, input) => {
        calls.push(`${command} ${args.join(" ")}`);

        if (command === "crontab") {
          const owner =
            args[0] === "-u" || args[1] === "-u"
              ? args[args.indexOf("-u") + 1]
              : user;

          if (args.indexOf("-l") !== -1) {
            if (given.crontabFails) {
              return { status: 1, stdout: "", stderr: given.crontabFails };
            }

            return crontabs[owner] === null || crontabs[owner] === undefined
              ? { status: 1, stdout: "", stderr: `no crontab for ${owner}\n` }
              : { status: 0, stdout: crontabs[owner], stderr: "" };
          }

          crontabs[owner] = input;
          return { status: 0, stdout: "", stderr: "" };
        }

        if (command === "systemctl") {
          if (given.systemctlFails) {
            return { status: 1, stdout: "", stderr: given.systemctlFails };
          }

          if (args[0] === "is-enabled") {
            return {
              status: timer.enabled === "enabled" ? 0 : 1,
              stdout: `${timer.enabled}\n`,
              stderr: "",
            };
          }

          if (args[0] === "is-active") {
            return {
              status: timer.active === "active" ? 0 : 3,
              stdout: `${timer.active}\n`,
              stderr: "",
            };
          }

          if (args[0] === "enable" && args[1] === "--now") {
            timer.enabled = "enabled";
            timer.active = "active";
          }
        }

        return { status: 0, stdout: "", stderr: "" };
      },
      isCronRunning: () => {
        return given.cronRunning === undefined ? true : given.cronRunning;
      },
    },
    given.effects || {},
  );

  return {
    effects: effects,
    files: files,
    calls: calls,
    crontabs: crontabs,
    timer: timer,
  };
};

const schedule = (server, options) => {
  const given = options || {};

  return scheduleBackups({
    folder: given.folder || FOLDER,
    settings: settingsOf(given.settings),
    env: Object.assign({ PATH: "/usr/local/bin:/usr/bin:/bin" }, given.env),
    apply: given.apply === undefined ? true : given.apply,
    areScheduledBackupsOn: given.areScheduledBackupsOn,
    effects: server.effects,
  });
};

const levelsOf = (result) => {
  return result.findings.map((entry) => {
    return `${entry.level}: ${entry.message}`;
  });
};

describe("BACKUP_SCHEDULE and BACKUP_AT", () => {
  test("daily at 03:00 when config.env says nothing, as an older config.env does", () => {
    expect(scheduleSettingsOf(settingsOf({}))).toEqual({
      mode: "daily",
      time: { hour: 3, minute: 0, text: "03:00" },
      problems: [],
    });
    expect(
      scheduleSettingsOf(
        settingsOf({ BACKUP_SCHEDULE: " Daily ", BACKUP_AT: "1:05" }),
      ),
    ).toEqual({
      mode: "daily",
      time: { hour: 1, minute: 5, text: "01:05" },
      problems: [],
    });
  });

  test("off is off, in any case", () => {
    expect(
      scheduleSettingsOf(settingsOf({ BACKUP_SCHEDULE: "OFF" })).mode,
    ).toBe("off");
  });

  test("a schedule that is neither daily nor off leaves the schedule as it is, and says so", () => {
    const read = scheduleSettingsOf(settingsOf({ BACKUP_SCHEDULE: "weekly" }));

    expect(read.mode).toBe(null);
    expect(read.problems[0].message).toBe(
      'BACKUP_SCHEDULE is "weekly" in config.env, which is neither daily nor off, so npm start left the backup schedule as it was.',
    );
  });

  test("a time that is no time of day is 03:00, and says so", () => {
    for (const at of ["25:00", "3pm", "03:60", "0300"]) {
      const read = scheduleSettingsOf(settingsOf({ BACKUP_AT: at }));

      expect(read.time.text).toBe("03:00");
      expect(read.problems[0].message).toBe(
        `BACKUP_AT is "${at}" in config.env, which is no time of day, so backups run at 03:00.`,
      );
    }

    expect(timeOf("23:59")).toEqual({ hour: 23, minute: 59, text: "23:59" });
    expect(timeOf("24:00")).toBe(null);
  });
});

describe("what npm start writes", () => {
  const run = {
    folder: FOLDER,
    bash: "/usr/bin/bash",
    pathValue: schedulePathOf(
      "/home/ada/.nvm/versions/node/v24.11.0/bin/node",
      "/usr/bin/docker",
    ),
    dockerSettings: [["DOCKER_HOST", "unix:///run/user/1000/docker.sock"]],
    home: "/root",
    user: "root",
    time: timeOf("03:00"),
  };

  test("a PATH with node's and docker's folders first, then the system's", () => {
    expect(run.pathValue).toBe(
      "/home/ada/.nvm/versions/node/v24.11.0/bin:/usr/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/sbin:/bin",
    );
    expect(schedulePathOf(null, null)).toBe(
      "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    );
  });

  test("systemd: a oneshot service that runs backup.sh --scheduled by its absolute path, and a timer that catches up after the server was off", () => {
    const files = scheduleFilesOf(run);

    expect(files.systemd.service).toContain(
      "ExecStart=/usr/bin/bash /opt/oneuptime/backup.sh --scheduled",
    );
    expect(files.systemd.service).toContain("Type=oneshot");
    expect(files.systemd.service).toContain(
      `Environment=PATH=${run.pathValue} DOCKER_HOST=unix:///run/user/1000/docker.sock HOME=/root`,
    );
    expect(files.systemd.timer).toContain("OnCalendar=*-*-* 03:00:00");
    expect(files.systemd.timer).toContain("Persistent=true");
    expect(files.systemd.timer).toContain("WantedBy=timers.target");
    expect(writtenForOf(files.systemd.timer)).toBe(FOLDER);
    expect(writtenForOf(files.systemd.service)).toBe(FOLDER);
    expect(scheduledTimeOf(files.systemd.timer)).toBe("03:00");
  });

  test("cron: a line for the user, at BACKUP_AT, with the PATH in the command", () => {
    const files = scheduleFilesOf(
      Object.assign({}, run, { time: timeOf("1:30") }),
    );

    expect(files.cron.split("\n")[2]).toBe(
      `30 1 * * * root PATH=${run.pathValue} DOCKER_HOST=unix:///run/user/1000/docker.sock /usr/bin/bash /opt/oneuptime/backup.sh --scheduled`,
    );
    expect(writtenForOf(files.cron)).toBe(FOLDER);
    expect(scheduledTimeOf(files.cron)).toBe("01:30");
    expect(files.crontabBlock).toEqual([
      "# BEGIN OneUptime backup of /opt/oneuptime (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)",
      `30 1 * * * PATH=${run.pathValue} DOCKER_HOST=unix:///run/user/1000/docker.sock /usr/bin/bash /opt/oneuptime/backup.sh --scheduled`,
      "# END OneUptime backup of /opt/oneuptime",
    ]);
  });

  test("a folder with spaces is quoted for the shell and for systemd", () => {
    const files = scheduleFilesOf(
      Object.assign({}, run, { folder: "/srv/one uptime", dockerSettings: [] }),
    );

    expect(files.crontabBlock[1]).toContain(
      "/usr/bin/bash '/srv/one uptime/backup.sh' --scheduled",
    );
    expect(files.systemd.service).toContain(
      'ExecStart=/usr/bin/bash "/srv/one uptime/backup.sh" --scheduled',
    );
  });

  test("cron: a % in a folder reaches the shell as it is, a backslash before it too", () => {
    const folder = "/srv/50%\\%";
    const line = scheduleFilesOf(
      Object.assign({}, run, { folder: folder, dockerSettings: [] }),
    ).crontabBlock[1];

    // What cron hands the shell: each \% a %, and the command ends at any other %.
    let command = "";
    let escaped = false;

    for (const character of line.split(" ").slice(5).join(" ")) {
      if (escaped) {
        command =
          character === "%"
            ? `${command.slice(0, -1)}%`
            : `${command}${character}`;
        escaped = false;
      } else if (character === "%") {
        break;
      } else {
        escaped = character === "\\";
        command = `${command}${character}`;
      }
    }

    const words = spawnSync("sh", ["-c", `printf '%s\\n' ${command}`], {
      encoding: "utf8",
    }).stdout.split("\n");

    expect(words).toContain(`${folder}/backup.sh`);
    expect(words).toContain("--scheduled");
  });

  test("a crontab keeps every other line, and the block of each folder is its own", () => {
    const block = scheduleFilesOf(run).crontabBlock;
    const other = scheduleFilesOf(
      Object.assign({}, run, { folder: "/srv/second" }),
    ).crontabBlock;
    const before = "MAILTO=ada@example.com\n0 1 * * * /usr/local/bin/rotate\n";
    const both = crontabWith(
      crontabWith(before, FOLDER, block),
      "/srv/second",
      other,
    );

    expect(both).toBe(`${before}${block.join("\n")}\n${other.join("\n")}\n`);
    // Written again in place.
    expect(crontabWith(both, FOLDER, block)).toBe(both);
    expect(crontabWithout(both, FOLDER)).toBe(`${before}${other.join("\n")}\n`);
    expect(crontabWithout(crontabWithout(both, FOLDER), "/srv/second")).toBe(
      before,
    );
  });
});

describe("a cron job of the operator's own", () => {
  test("runs backup.sh or npm run backup in this folder: by its path, from home, or after cd", () => {
    for (const line of [
      "0 3 * * * cd /opt/oneuptime && npm run backup",
      "0 3 * * * bash /opt/oneuptime/backup.sh >> /var/log/oneuptime-backup.log 2>&1",
      "15 2 * * * root cd '/opt/oneuptime' && ./backup.sh",
    ]) {
      expect(ownCronJobOf(`# my jobs\n${line}\n`, FOLDER, "/root")).toBe(line);
    }

    for (const line of [
      "0 3 * * * cd ~/oneuptime && npm run backup",
      "0 3 * * * $HOME/oneuptime/backup.sh",
      "0 3 * * * cd oneuptime && npm run backup",
    ]) {
      expect(ownCronJobOf(line, "/home/ada/oneuptime", "/home/ada")).toBe(line);
    }
  });

  test("another folder, a comment, a setting, or npm start's own block is none", () => {
    for (const text of [
      "0 3 * * * bash /opt/oneuptime2/backup.sh",
      "# 0 3 * * * bash /opt/oneuptime/backup.sh",
      "BACKUP=/opt/oneuptime/backup.sh",
      "0 3 * * * cd /opt/oneuptime && npm run update",
      scheduleFilesOf({
        folder: FOLDER,
        bash: "/usr/bin/bash",
        pathValue: "/usr/bin:/bin",
        dockerSettings: [],
        home: "/root",
        user: "root",
        time: timeOf("03:00"),
      }).crontabBlock.join("\n"),
    ]) {
      expect(ownCronJobOf(text, FOLDER, "/root")).toBe(null);
    }
  });
});

describe("npm start puts the schedule in place", () => {
  test("as root with systemd: a timer, enabled and started, and one line that says so", () => {
    const server = fakeServer();
    const result = schedule(server);

    expect(result.lines).toEqual([
      "  ✓ Backups: npm run backup now runs every day at 03:00, this server's time (systemd timer oneuptime-backup.timer), and writes what it did to /opt/oneuptime/Backups/backup.log. BACKUP_SCHEDULE=off in config.env turns it off.",
    ]);
    expect(server.calls).toEqual(
      expect.arrayContaining([
        `write ${SERVICE}`,
        `write ${TIMER}`,
        "systemctl daemon-reload",
        "systemctl enable oneuptime-backup.timer",
        "systemctl restart oneuptime-backup.timer",
      ]),
    );
    expect(server.files[TIMER]).toContain("OnCalendar=*-*-* 03:00:00");
    expect(server.files[SERVICE]).toContain(
      "ExecStart=/usr/bin/bash /opt/oneuptime/backup.sh --scheduled",
    );
    expect(server.files[SERVICE]).toContain(
      "PATH=/home/ada/.nvm/versions/node/v24.11.0/bin:/usr/bin:",
    );
    expect(levelsOf(result)).toEqual([
      "ok: npm run backup runs every day at 03:00, this server's time (systemd timer oneuptime-backup.timer).",
    ]);
  });

  test("again: nothing is written, and nothing is said", () => {
    const server = fakeServer();

    schedule(server);
    server.calls.length = 0;

    const again = schedule(server);

    expect(again.lines).toEqual([]);
    expect(
      server.calls.filter((call) => {
        return !/^systemctl is-(enabled|active) |^crontab -l/.test(call);
      }),
    ).toEqual([]);
  });

  test("as root without systemd: /etc/cron.d/oneuptime-backup", () => {
    const server = fakeServer({ folders: ["/etc/cron.d"] });
    const result = schedule(server);

    expect(result.lines[0]).toContain(`(${CRON_FILE})`);
    expect(server.files[CRON_FILE].split("\n")[2]).toMatch(
      /^0 3 \* \* \* root PATH=\S+ \/usr\/bin\/bash \/opt\/oneuptime\/backup\.sh --scheduled$/,
    );
  });

  test("as anyone else: the user's crontab, every line of it kept", () => {
    const server = fakeServer({
      user: "ada",
      crontabs: { ada: "0 1 * * * /home/ada/rotate.sh\n" },
    });
    const result = schedule(server, { settings: { BACKUP_AT: "02:15" } });

    expect(result.lines[0]).toContain(
      "every day at 02:15, this server's time (the crontab of ada)",
    );
    expect(server.crontabs.ada.split("\n")).toEqual([
      "0 1 * * * /home/ada/rotate.sh",
      "# BEGIN OneUptime backup of /opt/oneuptime (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)",
      expect.stringMatching(
        /^15 2 \* \* \* PATH=\S+ \/usr\/bin\/bash \/opt\/oneuptime\/backup\.sh --scheduled$/,
      ),
      "# END OneUptime backup of /opt/oneuptime",
      "",
    ]);
    expect(server.files[TIMER]).toBeUndefined();
  });

  test("a new BACKUP_AT is written over npm start's own schedule, in place", () => {
    const server = fakeServer({ user: "ada", crontabs: { ada: "" } });

    schedule(server);

    const moved = schedule(server, { settings: { BACKUP_AT: "04:45" } });

    expect(moved.lines).toEqual([
      "  ✓ Backups: npm run backup now runs every day at 04:45, this server's time (the crontab of ada): it runs at 03:00, and BACKUP_AT is 04:45.",
    ]);
    expect(server.crontabs.ada.match(/BEGIN OneUptime backup/g)).toHaveLength(
      1,
    );
    expect(server.crontabs.ada).toContain("45 4 * * * PATH=");
  });

  test("a folder that moved: the timer npm start wrote for the old one is written for this one", () => {
    const old = scheduleFilesOf({
      folder: "/root/oneuptime",
      bash: "/usr/bin/bash",
      pathValue: "/usr/bin:/bin",
      dockerSettings: [],
      home: "/root",
      user: "root",
      time: timeOf("03:00"),
    });
    const server = fakeServer({
      files: { [SERVICE]: old.systemd.service, [TIMER]: old.systemd.timer },
    });
    const result = schedule(server);

    expect(result.lines).toEqual([
      "  ✓ Backups: npm run backup now runs every day at 03:00, this server's time (systemd timer oneuptime-backup.timer): it backs up /root/oneuptime, which is gone.",
    ]);
    expect(writtenForOf(server.files[TIMER])).toBe(FOLDER);
  });

  test("a timer someone turned off is turned on again", () => {
    const server = fakeServer();

    schedule(server);
    server.timer.enabled = "disabled";
    server.timer.active = "inactive";

    const result = schedule(server);

    expect(server.calls).toContain(
      "systemctl enable --now oneuptime-backup.timer",
    );
    expect(result.lines).toEqual([
      "  ✓ Backups: the systemd timer oneuptime-backup.timer was off, and is on again: npm run backup runs every day at 03:00, this server's time.",
    ]);
  });
});

describe("nothing is scheduled, and what npm start scheduled is removed", () => {
  test("BACKUP_SCHEDULE=off", () => {
    const server = fakeServer();

    schedule(server);

    const result = schedule(server, { settings: { BACKUP_SCHEDULE: "off" } });

    expect(result.lines).toEqual([
      "  ✓ Backups: npm run backup is no longer scheduled: BACKUP_SCHEDULE=off in config.env.",
    ]);
    expect(server.files[TIMER]).toBeUndefined();
    expect(server.files[SERVICE]).toBeUndefined();
    expect(server.calls).toContain(
      "systemctl disable --now oneuptime-backup.timer",
    );
    expect(levelsOf(result)).toEqual([
      "note: npm run backup is not scheduled: BACKUP_SCHEDULE=off in config.env. Back this server up some other way.",
    ]);

    // And again: nothing to remove, nothing said.
    expect(
      schedule(server, { settings: { BACKUP_SCHEDULE: "off" } }).lines,
    ).toEqual([]);
  });

  test("off, from a crontab: the block goes, the rest stays", () => {
    const server = fakeServer({
      user: "ada",
      crontabs: { ada: "0 1 * * * /home/ada/rotate.sh\n" },
    });

    schedule(server);
    schedule(server, { settings: { BACKUP_SCHEDULE: "off" } });

    expect(server.crontabs.ada).toBe("0 1 * * * /home/ada/rotate.sh\n");
  });

  test("the Enterprise Edition's scheduled backups are on: none, and npm start says why", () => {
    const server = fakeServer();

    schedule(server);

    const result = schedule(server, { areScheduledBackupsOn: true });

    expect(result.lines).toEqual([
      "  ✓ Backups: the Enterprise Edition's scheduled backups are on, so npm run backup is no longer scheduled as well.",
    ]);
    expect(server.files[TIMER]).toBeUndefined();
    expect(levelsOf(result)).toEqual([
      "ok: The Enterprise Edition's scheduled backups are on, so npm run backup is not scheduled as well.",
    ]);
  });

  test("a server that could not say whether they are on is scheduled as one that said no", () => {
    for (const answer of [undefined, null, false]) {
      const server = fakeServer();

      schedule(server, { areScheduledBackupsOn: answer });
      expect(server.files[TIMER]).toContain("OnCalendar=");
    }
  });

  test("a cron job of the operator's own: none, and npm start's own is removed", () => {
    const server = fakeServer({
      files: {
        "/etc/crontab":
          "SHELL=/bin/sh\n30 2 * * * root cd /opt/oneuptime && npm run backup\n",
      },
    });
    const result = schedule(server);

    expect(result.lines).toEqual([]);
    expect(server.files[TIMER]).toBeUndefined();
    expect(levelsOf(result)).toEqual([
      "ok: A cron job of your own backs this server up (in /etc/crontab), so npm start schedules none.",
    ]);
  });
});

describe("what npm start did not write is never written over", () => {
  test("an operator's own /etc/cron.d/oneuptime-backup stays as it is", () => {
    const theirs = "0 4 * * * root /usr/local/bin/my-backup\n";
    const server = fakeServer({
      folders: ["/etc/cron.d"],
      files: { [CRON_FILE]: theirs },
    });

    schedule(server);
    schedule(server, { settings: { BACKUP_SCHEDULE: "off" } });

    expect(server.files[CRON_FILE]).toBe(theirs);
  });

  test("another installation's timer stays as it is, and this one goes to cron", () => {
    const second = scheduleFilesOf({
      folder: "/srv/second",
      bash: "/usr/bin/bash",
      pathValue: "/usr/bin:/bin",
      dockerSettings: [],
      home: "/root",
      user: "root",
      time: timeOf("03:00"),
    });
    const server = fakeServer({
      files: {
        [SERVICE]: second.systemd.service,
        [TIMER]: second.systemd.timer,
        "/srv/second/backup.sh": "#!/usr/bin/env bash\n",
      },
    });
    const result = schedule(server);

    expect(server.files[TIMER]).toBe(second.systemd.timer);
    expect(result.lines[0]).toContain(`(${CRON_FILE})`);
  });

  test("a crontab that cannot be read is never written", () => {
    const server = fakeServer({
      user: "ada",
      crontabFails: "crontab: cannot open your crontab: Permission denied",
    });
    const result = schedule(server);

    expect(
      server.calls.filter((call) => {
        return call === "crontab -";
      }),
    ).toEqual([]);
    expect(result.lines).toEqual([]);
    expect(result.findings[0].level).toBe("warn");
    expect(result.findings[0].message).toContain(
      "npm start could not schedule it: crontab -l said crontab: cannot open your crontab: Permission denied",
    );
  });
});

describe("npm run doctor, without --fix, says what is wrong and changes nothing", () => {
  test("missing: one thing worth a look, and how --fix schedules it", () => {
    const server = fakeServer();
    const result = schedule(server, { apply: false });

    expect(result.lines).toEqual([]);
    expect(
      server.calls.filter((call) =>
        /^write|^systemctl (enable|restart)/.test(call),
      ),
    ).toEqual([]);
    expect(result.findings).toEqual([
      {
        id: "backup-not-scheduled",
        level: "warn",
        message:
          "Nothing runs npm run backup on this server, so it is not backed up.",
        fix: "Run npm run doctor -- --fix (or npm start) to run it every day at 03:00, this server's time. Set BACKUP_SCHEDULE=off in config.env if you back it up another way.",
        details: [],
      },
    ]);
  });

  test("out of date, off but still there, or scheduled beside the Enterprise Edition's", () => {
    const server = fakeServer();

    schedule(server);

    expect(
      levelsOf(
        schedule(server, { apply: false, settings: { BACKUP_AT: "05:00" } }),
      ),
    ).toEqual([
      "warn: The schedule of npm run backup (systemd timer oneuptime-backup.timer) is out of date: it runs at 03:00, and BACKUP_AT is 05:00.",
    ]);
    expect(
      levelsOf(
        schedule(server, {
          apply: false,
          settings: { BACKUP_SCHEDULE: "off" },
        }),
      ),
    ).toEqual([
      "warn: npm run backup is scheduled (systemd timer oneuptime-backup.timer), although BACKUP_SCHEDULE=off in config.env.",
    ]);
    expect(
      levelsOf(schedule(server, { apply: false, areScheduledBackupsOn: true })),
    ).toEqual([
      "warn: npm run backup is scheduled (systemd timer oneuptime-backup.timer), and the Enterprise Edition's scheduled backups are on too, so the server is backed up twice.",
    ]);
    expect(server.files[TIMER]).toContain("OnCalendar=*-*-* 03:00:00");
  });

  test("a timer that is off, or a cron that does not run, is a schedule that never runs", () => {
    const server = fakeServer();

    schedule(server);
    server.timer.enabled = "disabled";
    server.timer.active = "inactive";

    expect(schedule(server, { apply: false }).findings[0]).toEqual(
      expect.objectContaining({
        level: "warn",
        message:
          "The systemd timer oneuptime-backup.timer is not running (disabled, inactive), so npm run backup does not run.",
      }),
    );

    const cron = fakeServer({
      user: "ada",
      crontabs: { ada: "" },
      cronRunning: false,
    });

    schedule(cron);
    expect(schedule(cron, { apply: false }).findings[0].message).toBe(
      "The schedule in the crontab of ada runs npm run backup, but cron does not run on this server, so it never does.",
    );
  });

  test("a doctor that is not root names sudo for what only root may change", () => {
    const server = fakeServer();

    schedule(server);

    const user = fakeServer({
      user: "ada",
      files: { [SERVICE]: server.files[SERVICE], [TIMER]: server.files[TIMER] },
    });
    const result = schedule(user, {
      apply: true,
      settings: { BACKUP_AT: "05:00" },
    });

    expect(result.lines).toEqual([]);
    expect(result.findings[0].fix).toBe("Run sudo npm run doctor -- --fix.");
    expect(user.calls.filter((call) => /^write/.test(call))).toEqual([]);
  });

  test("a doctor run by another user than npm start finds the schedule as it is: its HOME and node differ, and it does what config.env asks", () => {
    const server = fakeServer();

    schedule(server);

    const user = fakeServer({
      user: "grace",
      files: { [SERVICE]: server.files[SERVICE], [TIMER]: server.files[TIMER] },
      binaries: [
        "/usr/bin/docker",
        "/home/ada/.nvm/versions/node/v24.11.0/bin/node",
        "/home/grace/.local/bin/node",
      ],
      effects: { nodePath: "/home/grace/.local/bin/node" },
    });

    expect(levelsOf(schedule(user, { apply: false }))).toEqual([
      "ok: npm run backup runs every day at 03:00, this server's time (systemd timer oneuptime-backup.timer).",
    ]);
  });

  test("a schedule whose PATH no longer finds docker or node is out of date, and says which", () => {
    const server = fakeServer();

    schedule(server);

    const moved = fakeServer({
      files: { [SERVICE]: server.files[SERVICE], [TIMER]: server.files[TIMER] },
      binaries: ["/usr/bin/docker", "/opt/node-v24/bin/node"],
      effects: { nodePath: "/opt/node-v24/bin/node" },
    });

    expect(levelsOf(schedule(moved, { apply: false }))).toEqual([
      "warn: The schedule of npm run backup (systemd timer oneuptime-backup.timer) is out of date: the PATH it runs with finds no node.",
    ]);

    const again = schedule(moved);

    expect(again.lines).toEqual([
      "  ✓ Backups: npm run backup now runs every day at 03:00, this server's time (systemd timer oneuptime-backup.timer): the PATH it runs with finds no node.",
    ]);
    expect(moved.files[SERVICE]).toContain(
      "Environment=PATH=/opt/node-v24/bin:/usr/bin:",
    );
  });
});

describe("where nothing is scheduled", () => {
  test("a folder without backup.sh is no installation's: nothing is read, written or said", () => {
    const server = fakeServer();

    delete server.files[`${FOLDER}/backup.sh`];

    expect(schedule(server)).toEqual({ lines: [], findings: [] });
    expect(server.calls).toEqual([]);
  });

  test("off Linux: a note, and nothing written", () => {
    const server = fakeServer({ effects: { platform: "darwin" } });

    expect(levelsOf(schedule(server))).toEqual([
      "note: npm start schedules backups on Linux only: on this server, run npm run backup every day yourself.",
    ]);
    expect(server.calls).toEqual([]);
  });

  test("no systemd it may use and no cron: worth a look, with what to do", () => {
    const server = fakeServer({
      user: "ada",
      folders: [],
      effects: { hasCrontab: false },
    });
    const result = schedule(server);

    expect(levelsOf(result)).toEqual([
      "warn: Nothing runs npm run backup on this server, and npm start cannot schedule it: there is no systemd it may use (as root) and no cron.",
    ]);
  });

  test("a file system that refuses the write: worth a look, and npm start goes on", () => {
    const server = fakeServer({ readOnly: true });
    const result = schedule(server);

    expect(result.lines).toEqual([]);
    expect(levelsOf(result)).toEqual([
      "warn: npm run backup could not be scheduled (systemd timer oneuptime-backup.timer): /etc/systemd/system could not be written (EROFS).",
    ]);
  });

  test("an effect that throws is a finding, never the end of npm start", () => {
    const server = fakeServer({
      effects: {
        read: () => {
          throw new Error("boom");
        },
      },
    });

    expect(levelsOf(schedule(server))).toEqual([
      "warn: The schedule of npm run backup could not be checked (boom).",
    ]);
  });

  test("a folder whose path a schedule cannot hold", () => {
    const server = fakeServer({
      files: { "/srv/one$uptime/backup.sh": "#!/usr/bin/env bash\n" },
    });

    expect(levelsOf(schedule(server, { folder: "/srv/one$uptime" }))[0]).toBe(
      "warn: npm run backup cannot be scheduled for /srv/one$uptime: a schedule cannot hold some of the characters in its path.",
    );
    expect(server.calls.filter((call) => /^write/.test(call))).toEqual([]);
  });

  test("Docker settings a schedule cannot hold are left out, the others kept", () => {
    const server = fakeServer();

    schedule(server, {
      env: {
        DOCKER_HOST: "unix:///run/user/1000/docker.sock",
        DOCKER_CONTEXT: "it's mine",
      },
    });

    expect(server.files[SERVICE]).toContain(
      "DOCKER_HOST=unix:///run/user/1000/docker.sock",
    );
    expect(server.files[SERVICE]).not.toContain("DOCKER_CONTEXT");
  });
});
