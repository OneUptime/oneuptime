"use strict";

/**
 * npm start schedules `npm run doctor -- --report` (Scripts/Install/
 * DoctorSchedule.js, #12820), so OneUptime Health hears what only the
 * Docker Compose server sees - its containers, its disk, the certificate
 * people get - without anyone remembering to run the doctor.
 *
 * Its rules, each tested here against a fake server - its files, crontab,
 * systemctl and user - so nothing on the machine running the tests changes:
 *   - DOCTOR_SCHEDULE=15m (the default; 5m, 10m, 30m and 1h too) puts the
 *     schedule in the first place the server has: a systemd timer as root,
 *     /etc/cron.d as root without systemd, else the user's crontab; it runs
 *     `node <folder>/Scripts/Install/Doctor.js --report --every 15m
 *     --quiet` in the folder, with a PATH that holds node and docker;
 *   - it is written once: a second npm start changes nothing, and a new
 *     DOCTOR_SCHEDULE or a moved folder is written over what npm start wrote;
 *   - DOCTOR_SCHEDULE=off removes what npm start wrote;
 *   - what npm start did not write - an operator's file under its name, the
 *     rest of a crontab, the nightly backup's block - is never written over;
 *   - `npm run doctor` without --fix only says what is missing, out of date
 *     or not running;
 *   - a folder that is no installation - without the doctor, or without
 *     docker-compose.yml, as the throwaway folders other tests run npm
 *     start in - schedules nothing, and asks nothing of the server.
 */

const {
  CRON_FILE,
  crontabWith,
  crontabWithout,
  scheduleDoctor,
  scheduleFilesOf,
  scheduleSettingOf,
  scheduledEveryOf,
  writtenForOf,
} = require("../../Scripts/Install/DoctorSchedule");
const {
  scheduleFilesOf: backupScheduleFilesOf,
} = require("../../Scripts/Install/BackupSchedule");

const FOLDER = "/opt/oneuptime";
const SERVICE = "/etc/systemd/system/oneuptime-doctor.service";
const TIMER = "/etc/systemd/system/oneuptime-doctor.timer";
const NODE = "/home/ada/.nvm/versions/node/v24.11.0/bin/node";

const settingsOf = (entries) => {
  return new Map(Object.entries(entries || {}));
};

// What every installation holds: the doctor, and docker-compose.yml beside it.
const installationFiles = (folder) => {
  return {
    [`${folder}/Scripts/Install/Doctor.js`]: "// the doctor\n",
    [`${folder}/docker-compose.yml`]: "services: {}\n",
  };
};

/*
 * A fake Linux server: { files } by path, { crontabs } by user (null when
 * the user has none), what systemctl answers, and every call made.
 */
const fakeServer = (state) => {
  const given = state || {};
  const files = Object.assign(installationFiles(FOLDER), given.files || {});
  const folders = new Set(
    given.folders || ["/run/systemd/system", "/etc/cron.d"],
  );
  const binaries = new Set(given.binaries || ["/usr/bin/docker", NODE]);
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
      nodePath: NODE,
      hasCrontab: true,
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
      list: () => {
        return [];
      },
      write: (file, text) => {
        calls.push(`write ${file}`);
        files[file] = text;
      },
      remove: (file) => {
        calls.push(`remove ${file}`);
        delete files[file];
      },
      which: (name) => {
        return { docker: "/usr/bin/docker" }[name] || null;
      },
      run: (command, args, input) => {
        calls.push(`${command} ${args.join(" ")}`);

        if (command === "crontab") {
          if (args.indexOf("-l") !== -1) {
            return crontabs[user] === null || crontabs[user] === undefined
              ? { status: 1, stdout: "", stderr: `no crontab for ${user}\n` }
              : { status: 0, stdout: crontabs[user], stderr: "" };
          }

          crontabs[user] = input;
          return { status: 0, stdout: "", stderr: "" };
        }

        if (command === "systemctl") {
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

  return scheduleDoctor({
    folder: given.folder || FOLDER,
    settings: settingsOf(given.settings),
    env: Object.assign({ PATH: "/usr/local/bin:/usr/bin:/bin" }, given.env),
    apply: given.apply === undefined ? true : given.apply,
    effects: server.effects,
  });
};

const levelsOf = (result) => {
  return result.findings.map((entry) => {
    return `${entry.level}: ${entry.message}`;
  });
};

const idsOf = (result) => {
  return result.findings.map((entry) => {
    return entry.id;
  });
};

describe("DOCTOR_SCHEDULE", () => {
  test("every 15 minutes when config.env says nothing, as an older config.env does", () => {
    expect(scheduleSettingOf(settingsOf({}))).toEqual({
      mode: "scheduled",
      every: "15m",
      everyMinutes: 15,
      problems: [],
    });
    expect(scheduleSettingOf(settingsOf({ DOCTOR_SCHEDULE: "  " })).every).toBe(
      "15m",
    );
  });

  test("5m, 10m, 15m, 30m or 1h, in any case", () => {
    for (const [value, minutes] of [
      ["5m", 5],
      ["10m", 10],
      ["30M", 30],
      [" 1h ", 60],
    ]) {
      expect(
        scheduleSettingOf(settingsOf({ DOCTOR_SCHEDULE: value })).everyMinutes,
      ).toBe(minutes);
    }
  });

  test("off is off, in any case", () => {
    expect(scheduleSettingOf(settingsOf({ DOCTOR_SCHEDULE: "Off" })).mode).toBe(
      "off",
    );
  });

  test("anything else leaves the schedule as it is, and says so", () => {
    for (const value of ["2m", "15", "daily", "1d"]) {
      const read = scheduleSettingOf(settingsOf({ DOCTOR_SCHEDULE: value }));

      expect(read.mode).toBe(null);
      expect(read.problems[0].message).toBe(
        `DOCTOR_SCHEDULE is "${value}" in config.env, which is no schedule the doctor runs on, so npm start left its schedule as it was.`,
      );
    }
  });
});

describe("what npm start writes", () => {
  const run = {
    folder: FOLDER,
    node: NODE,
    pathValue: "/home/ada/.nvm/versions/node/v24.11.0/bin:/usr/bin:/bin",
    dockerSettings: [["DOCKER_HOST", "unix:///run/user/1000/docker.sock"]],
    home: "/root",
    user: "root",
    every: "15m",
    everyMinutes: 15,
  };

  test("systemd: a oneshot service that runs the doctor in the folder, and a timer every 15 minutes", () => {
    const files = scheduleFilesOf(run);

    expect(files.systemd.service).toContain("Type=oneshot");
    expect(files.systemd.service).toContain(`WorkingDirectory=${FOLDER}`);
    expect(files.systemd.service).toContain(
      `ExecStart=${NODE} /opt/oneuptime/Scripts/Install/Doctor.js --report --every 15m --quiet`,
    );
    expect(files.systemd.service).toContain(
      `Environment=PATH=${run.pathValue} DOCKER_HOST=unix:///run/user/1000/docker.sock HOME=/root`,
    );
    // Exit 1 is a run that found something to fix: one that did its work.
    expect(files.systemd.service).toContain("SuccessExitStatus=1");
    expect(files.systemd.timer).toContain("OnCalendar=*:0/15");
    expect(files.systemd.timer).toContain("WantedBy=timers.target");
    expect(writtenForOf(files.systemd.timer)).toBe(FOLDER);
    expect(writtenForOf(files.systemd.service)).toBe(FOLDER);
    expect(scheduledEveryOf(files.systemd.service)).toBe(15);
  });

  test("every hour: hourly, and minute 0 for cron", () => {
    const files = scheduleFilesOf(
      Object.assign({}, run, { every: "1h", everyMinutes: 60 }),
    );

    expect(files.systemd.timer).toContain("OnCalendar=hourly");
    expect(files.crontabBlock[1]).toMatch(/^0 \* \* \* \* cd /);
    expect(scheduledEveryOf(files.crontabBlock.join("\n"))).toBe(60);
  });

  test("cron: a line for the user, in the folder, with the PATH, and nothing mailed", () => {
    const files = scheduleFilesOf(run);

    expect(files.cron.split("\n")[2]).toBe(
      `*/15 * * * * root cd /opt/oneuptime && PATH=${run.pathValue} DOCKER_HOST=unix:///run/user/1000/docker.sock ${NODE} /opt/oneuptime/Scripts/Install/Doctor.js --report --every 15m --quiet >/dev/null 2>&1`,
    );
    expect(writtenForOf(files.cron)).toBe(FOLDER);
    expect(files.crontabBlock).toEqual([
      "# BEGIN OneUptime doctor of /opt/oneuptime (npm start writes this from DOCTOR_SCHEDULE in config.env)",
      `*/15 * * * * cd /opt/oneuptime && PATH=${run.pathValue} DOCKER_HOST=unix:///run/user/1000/docker.sock ${NODE} /opt/oneuptime/Scripts/Install/Doctor.js --report --every 15m --quiet >/dev/null 2>&1`,
      "# END OneUptime doctor of /opt/oneuptime",
    ]);
  });

  test("a folder with spaces is quoted for the shell and for systemd", () => {
    const files = scheduleFilesOf(
      Object.assign({}, run, { folder: "/srv/one uptime", dockerSettings: [] }),
    );

    expect(files.crontabBlock[1]).toContain("cd '/srv/one uptime' && PATH=");
    expect(files.crontabBlock[1]).toContain(
      "'/srv/one uptime/Scripts/Install/Doctor.js' --report",
    );
    expect(files.systemd.service).toContain(
      `ExecStart=${NODE} "/srv/one uptime/Scripts/Install/Doctor.js" --report`,
    );
  });

  test("a crontab keeps every other line, the nightly backup's block among them", () => {
    const backup = backupScheduleFilesOf({
      folder: FOLDER,
      bash: "/usr/bin/bash",
      pathValue: "/usr/bin:/bin",
      dockerSettings: [],
      home: "/root",
      user: "root",
      time: { hour: 3, minute: 0, text: "03:00" },
    }).crontabBlock;
    const block = scheduleFilesOf(run).crontabBlock;
    const before = `MAILTO=ada@example.com\n${backup.join("\n")}\n`;
    const both = crontabWith(before, FOLDER, block);

    expect(both).toBe(`${before}${block.join("\n")}\n`);
    // Written again in place.
    expect(crontabWith(both, FOLDER, block)).toBe(both);
    expect(crontabWithout(both, FOLDER)).toBe(before);
  });
});

describe("npm start puts the schedule in place", () => {
  test("as root with systemd: a timer, enabled and started, and one line that says so", () => {
    const server = fakeServer();
    const result = schedule(server);

    expect(result.mode).toBe("scheduled");
    expect(result.lines).toEqual([
      "  ✓ Checks: npm run doctor -- --report now runs every 15 minutes (systemd timer oneuptime-doctor.timer), and tells OneUptime Health what it finds. DOCTOR_SCHEDULE=off in config.env turns it off.",
    ]);
    expect(server.calls).toEqual(
      expect.arrayContaining([
        `write ${SERVICE}`,
        `write ${TIMER}`,
        "systemctl daemon-reload",
        "systemctl enable oneuptime-doctor.timer",
        "systemctl restart oneuptime-doctor.timer",
      ]),
    );
    expect(server.files[SERVICE]).toContain(
      `ExecStart=${NODE} /opt/oneuptime/Scripts/Install/Doctor.js --report --every 15m --quiet`,
    );
    expect(levelsOf(result)).toEqual([
      "ok: npm run doctor -- --report runs every 15 minutes (systemd timer oneuptime-doctor.timer), and tells OneUptime Health what it finds.",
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

  test("as root without systemd: /etc/cron.d/oneuptime-doctor", () => {
    const server = fakeServer({ folders: ["/etc/cron.d"] });
    const result = schedule(server, { settings: { DOCTOR_SCHEDULE: "5m" } });

    expect(result.lines[0]).toContain(`every 5 minutes (${CRON_FILE})`);
    expect(server.files[CRON_FILE].split("\n")[2]).toMatch(
      /^\*\/5 \* \* \* \* root cd \/opt\/oneuptime && PATH=\S+ \S+\/node \/opt\/oneuptime\/Scripts\/Install\/Doctor\.js --report --every 5m --quiet >\/dev\/null 2>&1$/,
    );
  });

  test("as anyone else: the user's crontab, every line of it kept", () => {
    const server = fakeServer({
      user: "ada",
      crontabs: { ada: "0 1 * * * /home/ada/rotate.sh\n" },
    });
    const result = schedule(server, { settings: { DOCTOR_SCHEDULE: "30m" } });

    expect(result.lines[0]).toContain("every 30 minutes (the crontab of ada)");
    expect(server.crontabs.ada.split("\n")).toEqual([
      "0 1 * * * /home/ada/rotate.sh",
      "# BEGIN OneUptime doctor of /opt/oneuptime (npm start writes this from DOCTOR_SCHEDULE in config.env)",
      expect.stringMatching(
        /^\*\/30 \* \* \* \* cd \/opt\/oneuptime && PATH=\S+ \S+ \/opt\/oneuptime\/Scripts\/Install\/Doctor\.js --report --every 30m --quiet >\/dev\/null 2>&1$/,
      ),
      "# END OneUptime doctor of /opt/oneuptime",
      "",
    ]);
    expect(server.files[TIMER]).toBeUndefined();
  });

  test("a new DOCTOR_SCHEDULE is written over npm start's own schedule, in place", () => {
    const server = fakeServer({ user: "ada", crontabs: { ada: "" } });

    schedule(server);

    const changed = schedule(server, { settings: { DOCTOR_SCHEDULE: "1h" } });

    expect(changed.lines).toEqual([
      "  ✓ Checks: npm run doctor -- --report now runs every hour (the crontab of ada): it runs every 15 minutes, and DOCTOR_SCHEDULE is 1h.",
    ]);
    expect(server.crontabs.ada.match(/BEGIN OneUptime doctor/g)).toHaveLength(
      1,
    );
    expect(server.crontabs.ada).toContain("--every 1h");
  });

  test("a folder that moved: the timer npm start wrote for the old one, which is gone, is written for this one", () => {
    const server = fakeServer();

    schedule(server);
    const timer = server.files[TIMER];

    delete server.files[`${FOLDER}/Scripts/Install/Doctor.js`];
    Object.assign(server.files, installationFiles("/srv/new"));

    const moved = schedule(server, { folder: "/srv/new" });

    expect(moved.lines[0]).toContain(
      "now runs every 15 minutes (systemd timer oneuptime-doctor.timer): it checks /opt/oneuptime, which is gone.",
    );
    expect(server.files[TIMER]).not.toBe(timer);
    expect(writtenForOf(server.files[TIMER])).toBe("/srv/new");
  });

  test("a timer that was turned off is turned on again", () => {
    const server = fakeServer();

    schedule(server);
    server.timer.enabled = "disabled";
    server.timer.active = "inactive";

    const again = schedule(server);

    expect(again.lines).toEqual([
      "  ✓ Checks: the systemd timer oneuptime-doctor.timer was off, and is on again: npm run doctor -- --report runs every 15 minutes.",
    ]);
    expect(idsOf(again)).toEqual(["doctor-scheduled"]);
  });
});

describe("DOCTOR_SCHEDULE=off", () => {
  test("removes npm start's timer, and says the server's own view is not reported", () => {
    const server = fakeServer();

    schedule(server);

    const off = schedule(server, { settings: { DOCTOR_SCHEDULE: "off" } });

    expect(off.mode).toBe("off");
    expect(off.lines).toEqual([
      "  ✓ Checks: npm run doctor -- --report is no longer scheduled: DOCTOR_SCHEDULE=off in config.env.",
    ]);
    expect(server.files[TIMER]).toBeUndefined();
    expect(server.files[SERVICE]).toBeUndefined();
    expect(server.calls).toContain(
      "systemctl disable --now oneuptime-doctor.timer",
    );
    expect(idsOf(off)).toEqual(["doctor-schedule-off"]);
  });

  test("removes npm start's block from a crontab, and keeps the rest", () => {
    const server = fakeServer({
      user: "ada",
      crontabs: { ada: "0 1 * * * /home/ada/rotate.sh\n" },
    });

    schedule(server);
    schedule(server, { settings: { DOCTOR_SCHEDULE: "off" } });

    expect(server.crontabs.ada).toBe("0 1 * * * /home/ada/rotate.sh\n");
  });

  test("npm run doctor without --fix only says it is left over", () => {
    const server = fakeServer();

    schedule(server);

    const checked = schedule(server, {
      settings: { DOCTOR_SCHEDULE: "off" },
      apply: false,
    });

    expect(idsOf(checked)).toEqual(["doctor-schedule-left-over"]);
    expect(server.files[TIMER]).toBeDefined();
  });
});

describe("what npm start did not write is left alone", () => {
  test("an operator's own timer under the name: the next place, /etc/cron.d", () => {
    const own = "[Timer]\nOnCalendar=daily\n";
    const server = fakeServer({ files: { [TIMER]: own } });
    const result = schedule(server);

    expect(server.files[TIMER]).toBe(own);
    expect(result.lines[0]).toContain(`(${CRON_FILE})`);
  });

  test("an operator's own timer under the name is never removed by off", () => {
    const own = "[Timer]\nOnCalendar=daily\n";
    const server = fakeServer({ files: { [TIMER]: own } });

    schedule(server, { settings: { DOCTOR_SCHEDULE: "off" } });

    expect(server.files[TIMER]).toBe(own);
  });

  test("a crontab that cannot be read is never written", () => {
    const server = fakeServer({
      user: "ada",
      effects: {
        run: (command, args) => {
          return command === "crontab" && args.indexOf("-l") !== -1
            ? { status: 1, stdout: "", stderr: "crontab: permission denied" }
            : { status: 0, stdout: "", stderr: "" };
        },
      },
    });
    const result = schedule(server);

    expect(result.lines).toEqual([]);
    expect(levelsOf(result)).toEqual([
      "warn: Nothing runs npm run doctor -- --report on this server, and npm start could not schedule it: crontab -l said crontab: permission denied.",
    ]);
  });
});

describe("npm run doctor, without --fix, says what is wrong", () => {
  test("nothing scheduled: worth a look, with the fix", () => {
    const server = fakeServer();
    const result = schedule(server, { apply: false });

    expect(
      server.calls.filter((call) => /^write|^systemctl e/.test(call)),
    ).toEqual([]);
    expect(result.findings).toEqual([
      expect.objectContaining({
        id: "doctor-not-scheduled",
        level: "warn",
        message:
          "Nothing runs npm run doctor -- --report on this server, so OneUptime Health does not hear what only the server sees: its containers, its disk and its certificate.",
        fix: "Run npm start (or npm run doctor -- --fix) to run it every 15 minutes. DOCTOR_SCHEDULE=off in config.env turns this off.",
      }),
    ]);
  });

  test("a schedule out of date: worth a look", () => {
    const server = fakeServer();

    schedule(server);

    const checked = schedule(server, {
      settings: { DOCTOR_SCHEDULE: "5m" },
      apply: false,
    });

    expect(levelsOf(checked)).toEqual([
      "warn: The schedule of npm run doctor -- --report (systemd timer oneuptime-doctor.timer) is out of date: it runs every 15 minutes, and DOCTOR_SCHEDULE is 5m.",
    ]);
  });

  test("a timer that is off: worth a look", () => {
    const server = fakeServer();

    schedule(server);
    server.timer.active = "inactive";

    const checked = schedule(server, { apply: false });

    expect(idsOf(checked)).toEqual(["doctor-schedule-not-running"]);
  });

  test("cron that does not run: worth a look", () => {
    const server = fakeServer({ user: "ada", crontabs: { ada: "" } });

    schedule(server);
    server.effects.isCronRunning = () => {
      return false;
    };

    const checked = schedule(server, { apply: false });

    expect(levelsOf(checked)).toEqual([
      "warn: The schedule in the crontab of ada runs npm run doctor -- --report, but cron does not run on this server, so it never does.",
    ]);
  });

  test("a setting that is no schedule: worth a look, and the schedule left as it is", () => {
    const server = fakeServer();
    const result = schedule(server, {
      settings: { DOCTOR_SCHEDULE: "hourly" },
    });

    expect(result.mode).toBe(null);
    expect(idsOf(result)).toEqual(["doctor-schedule-setting-invalid"]);
    expect(server.calls).toEqual([]);
  });
});

describe("where nothing is scheduled", () => {
  test("a folder without docker-compose.yml or without the doctor is no installation: nothing is asked or written", () => {
    for (const missing of [
      `${FOLDER}/docker-compose.yml`,
      `${FOLDER}/Scripts/Install/Doctor.js`,
    ]) {
      const server = fakeServer();

      delete server.files[missing];

      expect(schedule(server)).toEqual({ lines: [], findings: [], mode: null });
      expect(server.calls).toEqual([]);
    }
  });

  test("off Linux: a note, and nothing written", () => {
    const server = fakeServer({ effects: { platform: "darwin" } });
    const result = schedule(server);

    expect(idsOf(result)).toEqual(["doctor-schedule-not-linux"]);
    expect(server.calls).toEqual([]);
  });

  test("a folder a schedule cannot hold: worth a look", () => {
    const folder = "/srv/one$uptime";
    const server = fakeServer({ files: installationFiles(folder) });
    const result = schedule(server, { folder: folder });

    expect(idsOf(result)).toEqual(["doctor-schedule-folder-unsupported"]);
    expect(
      server.calls.filter((call) => {
        return /^write/.test(call);
      }),
    ).toEqual([]);
  });

  test("an error is a finding, never the end of npm start", () => {
    const server = fakeServer({
      effects: {
        read: () => {
          throw new Error("disk on fire");
        },
      },
    });
    const result = schedule(server);

    expect(result.mode).toBe(null);
    expect(levelsOf(result)).toEqual([
      "warn: The schedule of npm run doctor -- --report could not be checked (disk on fire).",
    ]);
  });
});
