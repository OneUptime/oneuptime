"use strict";

/**
 * Every script of Scripts/Install that changes config.env writes it whole
 * or not at all (Scripts/Install/WriteConfig.js, #13029). config.env holds
 * DATABASE_PASSWORD and ENCRYPTION_SECRET, without which OneUptime's data
 * cannot be read, and fs.writeFileSync over it empties it before it writes:
 * a write that failed partway - on a full disk, or a process stopped
 * halfway - left it cut short, or empty.
 *
 * The scripts are read for every write they make: WriteConfig.js's, or one
 * of a file that is not config.env, named here with what it writes. Then
 * each script that changes config.env runs on a disk that fills up as it
 * writes it (Utils/ConfigFileSystems.js), and config.env must be as it was.
 * npm run update's writes, the doctor's, npm run config -- set's,
 * ./oneuptime configure's and npm run upgrade-postgres's are run so beside
 * their other tests (NpmUpdate, WriteConfig, OneUptimeCommand and
 * UpgradePostgres).
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const { fullDisk, onFullDisk } = require("./Utils/ConfigFileSystems");
const {
  readSettings,
  init: replacePlaceholderSecrets,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const {
  init: followIngressPort,
} = require("../../Scripts/Install/FollowIngressPort");
const {
  init: pointCnameRecordsAtHost,
} = require("../../Scripts/Install/PointCnameRecordsAtHost");
const { applyMemoryBudget } = require("../../Scripts/Install/MemoryBudget");
const { offerLowRamProfile } = require("../../Scripts/Install/LowRamProfile");
const {
  run: generateDatabasePassword,
  COMPOSE_CONFIG_COMMAND,
} = require("../../Scripts/Install/GenerateDatabasePassword");
const {
  init: mergeEnvTemplate,
} = require("../../Scripts/Install/MergeEnvTemplate");
const {
  run: replaceValueInConfig,
} = require("../../Scripts/Install/ReplaceValueInConfig");
const { prepareConfig } = require("../../Scripts/Install/Preflight");
const {
  run: rotateEncryptionSecret,
} = require("../../Scripts/Install/RotateEncryptionSecret");
const { setSetting } = require("../../Scripts/Install/EditConfig");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const INSTALL_DIRECTORY = path.join(REPO_ROOT, "Scripts", "Install");
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const GB = 1024 * 1024 * 1024;

/*
 * The calls that write a file's bytes or put one file in another's place,
 * and an open for writing.
 */
const WRITE_CALL =
  /\b(writeFileSync|appendFileSync|copyFileSync|createWriteStream|writeSync|renameSync|truncateSync|ftruncateSync|cpSync|copyFile|writeFile|appendFile|rename)\s*\(|\bopenSync\s*\([^)]*?,\s*["'`](?:w|a|r\+|w\+|a\+|wx|ax)["'`]/g;

/*
 * The scripts that write, with what: config.env only through WriteConfig.js
 * (writeFileAtomically, rewriteConfig, configWriter), and these files
 * otherwise. A script that starts writing config.env another way fails here.
 */
const WRITES = {
  "BackupSchedule.js": {
    count: 1,
    what: "the cron or systemd timer that runs backup.sh",
  },
  "DiagnoseServerScript.js": {
    count: 1,
    what: "HelmChart/Public/diagnose.sh, with the doctor's renderer in it",
  },
  "ExportHelmValues.js": { count: 1, what: "the Helm values it exports" },
  "GenerateQuickstart.js": { count: 1, what: "compose.quickstart.yml" },
  "OldImages.js": { count: 1, what: "the list of images an update left" },
  "RotateEncryptionSecret.js": {
    count: 2,
    what: "config.env and its copy, through the effect its script gives it, which is WriteConfig.js's writeFileAtomically",
  },
  "RunningVersion.js": {
    count: 2,
    what: ".oneuptime/running-version and .oneuptime/previous-version",
  },
  "SupportBundle.js": { count: 1, what: "the support bundle" },
  "SyncPackageVersions.js": {
    count: 4,
    what: "the package.json and package-lock.json files, and the Rust workspaces' Cargo.toml and Cargo.lock files",
  },
  "UpgradePostgres.js": { count: 1, what: "the dump of PostgreSQL's data" },
  "WriteConfig.js": {
    count: 4,
    what: "config.env, whole or not at all, and its copy",
  },
};

// Every write call of a script, but in comments: [{ line, call }].
const writesIn = (text) => {
  const found = [];

  text.split("\n").forEach((line, index) => {
    const code = line.trim();

    if (
      code.startsWith("*") ||
      code.startsWith("//") ||
      code.startsWith("/*")
    ) {
      return;
    }

    for (const match of line.matchAll(WRITE_CALL)) {
      found.push({ line: index + 1, call: match[0] });
    }
  });

  return found;
};

describe("how the install scripts write config.env (#13029)", () => {
  const scripts = fs.readdirSync(INSTALL_DIRECTORY).filter((name) => {
    return name.endsWith(".js");
  });

  test("the scripts are found", () => {
    expect(scripts).toEqual(
      expect.arrayContaining([
        "Update.js",
        "Config.js",
        "Configure.js",
        "WriteConfig.js",
      ]),
    );
  });

  test.each(
    fs
      .readdirSync(INSTALL_DIRECTORY)
      .filter((name) => {
        return name.endsWith(".js");
      })
      .map((name) => {
        return [name];
      }),
  )("%s writes config.env only through WriteConfig.js", (name) => {
    const writes = writesIn(
      fs.readFileSync(path.join(INSTALL_DIRECTORY, name), "utf8"),
    ).map((write) => {
      return `${name}:${write.line}: ${write.call}`;
    });
    const allowed = WRITES[name] ? WRITES[name].count : 0;

    // A new write: config.env's goes through WriteConfig.js; another file's is named in WRITES.
    expect(writes.length > allowed ? writes : []).toEqual([]);
    expect(writes).toHaveLength(allowed);
  });

  test("each write the list names is there, so the list stays true", () => {
    for (const name of Object.keys(WRITES)) {
      expect(fs.existsSync(path.join(INSTALL_DIRECTORY, name))).toBe(true);
    }
  });

  // A redirect into config.env, sed -i, or a copy, move or tee onto it.
  const OVERWRITES =
    /(>>?\s*["']?(\.\/)?config\.env\b|sed\s+-i[^|;&]*config\.env\b|\b(cp|mv|install)\s[^|;&]*\sconfig\.env\b|\btee\s[^|;&]*config\.env\b)/;

  /*
   * The one-line installer, `curl -fsSL https://oneuptime.com/install.sh |
   * bash`, which writes config.env as these scripts do (#13235).
   */
  const HOME_INSTALLER = path.join(
    REPO_ROOT,
    "packages",
    "Home",
    "Scripts",
    "Install.sh",
  );

  // A script's lines but its comments.
  const codeOf = (file) => {
    return fs
      .readFileSync(file, "utf8")
      .split("\n")
      .filter((line) => {
        return !line.trim().startsWith("#");
      });
  };

  test("the shell scripts beside them, and the one-line installer, never write config.env over itself", () => {
    const shellScripts = fs
      .readdirSync(INSTALL_DIRECTORY)
      .filter((name) => {
        return name.endsWith(".sh");
      })
      .map((name) => {
        return path.join(INSTALL_DIRECTORY, name);
      })
      .concat([HOME_INSTALLER]);

    expect(shellScripts.length).toBeGreaterThan(1);

    for (const file of shellScripts) {
      const name = path.relative(REPO_ROOT, file);
      const lines = codeOf(file).filter((line) => {
        return OVERWRITES.test(line);
      });

      expect({ name: name, lines: lines }).toEqual({ name: name, lines: [] });
    }
  });

  test("the one-line installer puts config.env's new text in its place in one way: a draft beside it, renamed over it (#13235)", () => {
    const code = codeOf(HOME_INSTALLER);

    expect(
      code.filter((line) => {
        return /\bmv\s/.test(line);
      }),
    ).toEqual([
      '    mv -f "$1" "$(config_env_file)" || config_env_not_written "$1"',
    ]);
    // Its drafts are named as WriteConfig.js's are, which .gitignore keeps out of git.
    expect(
      code.filter((line) => {
        return /\bmktemp\b/.test(line);
      }),
    ).toEqual([
      expect.stringContaining(
        'draft=$(mktemp "$(dirname "$file")/config.env.tmp-XXXXXX")',
      ),
    ]);
    expect(
      fs.readFileSync(path.join(REPO_ROOT, ".gitignore"), "utf8").split("\n"),
    ).toContain("config.env.tmp-*");
  });

  test("the guard finds the one-line installer's old writes of config.env", () => {
    expect(OVERWRITES.test('    cat "$temporary" > config.env')).toBe(true);
    expect(OVERWRITES.test("        cp config.example.env config.env")).toBe(
      true,
    );
    expect(
      OVERWRITES.test(
        '    mv -f "$1" "$(config_env_file)" || config_env_not_written "$1"',
      ),
    ).toBe(false);
  });

  test("the guard finds a write of config.env made another way", () => {
    expect(
      writesIn('  fs.writeFileSync("./config.env", merged.contents);\n'),
    ).toEqual([{ line: 1, call: "writeFileSync(" }]);
    expect(writesIn("  fs.copyFileSync(templatePath, configPath);\n")).toEqual([
      { line: 1, call: "copyFileSync(" },
    ]);
    expect(writesIn("  // fs.writeFileSync(file, text) wrote it\n")).toEqual(
      [],
    );
  });
});

/*
 * Each script that changes config.env, on a disk that fills up as it
 * writes it: config.env is as it was, nothing of the write is left beside
 * it, and the script does what it did when a write failed before.
 */
describe("a disk that fills up as a script writes config.env (#13029)", () => {
  let folder;
  let configPath;

  beforeEach(() => {
    folder = fs.mkdtempSync(path.join(os.tmpdir(), "config-env-writes-"));
    configPath = path.join(folder, "config.env");
  });

  afterEach(() => {
    fs.rmSync(folder, { recursive: true, force: true });
  });

  const configWith = (contents) => {
    fs.writeFileSync(configPath, contents);
    fs.chmodSync(configPath, 0o600);
    return contents;
  };

  // What is beside config.env: no temporary file, no copy.
  const leftBeside = () => {
    return fs.readdirSync(folder).filter((name) => {
      return name.startsWith("config.env.");
    });
  };

  const expectAsItWas = (contents, disk) => {
    expect(fs.readFileSync(configPath, "utf8")).toBe(contents);
    expect(fs.statSync(configPath).mode & 0o777).toBe(0o600);
    expect(leftBeside()).toEqual([]);

    if (disk) {
      expect(disk.failed).toBe(1);
    }
  };

  test("the disk itself: the same script writes the half it had room for, as fs.writeFileSync over config.env did", () => {
    const before = configWith(TEMPLATE);

    expect(() => {
      onFullDisk(() => {
        fs.writeFileSync(configPath, `${before}EXTRA=1\n`);
      });
    }).toThrow(expect.objectContaining({ code: "ENOSPC" }));
    expect(fs.readFileSync(configPath, "utf8").length).toBeLessThan(
      before.length,
    );
    // And fs is as it was after it.
    fs.writeFileSync(configPath, before);
    expect(fs.readFileSync(configPath, "utf8")).toBe(before);
  });

  test("npm start's placeholder secrets (ReplacePlaceholderSecrets.js): said, and config.env as it was", () => {
    const before = configWith(TEMPLATE);
    const disk = fullDisk();
    const warned = [];

    expect(
      replacePlaceholderSecrets({
        path: configPath,
        fileSystem: disk,
        log: () => {},
        warn: (line) => {
          warned.push(line);
        },
        makeVapidKeys: () => {
          return { publicKey: "public", privateKey: "private" };
        },
      }),
    ).toEqual([]);
    expect(warned.join("\n")).toContain(
      "config.env could not be written (ENOSPC: no space left on device",
    );
    expectAsItWas(before, disk);
  });

  test("npm start's URLs of the ingress (FollowIngressPort.js)", () => {
    const before = configWith(
      setSetting(TEMPLATE, "ONEUPTIME_HTTP_PORT", "8080"),
    );
    const disk = fullDisk();

    expect(
      followIngressPort({ path: configPath, fileSystem: disk, log: () => {} }),
    ).toEqual([]);
    expectAsItWas(before, disk);
  });

  test("npm start's CNAME records (PointCnameRecordsAtHost.js)", () => {
    const before = configWith(
      setSetting(TEMPLATE, "HOST", "status.example.com"),
    );
    const disk = fullDisk();

    expect(
      pointCnameRecordsAtHost({
        path: configPath,
        fileSystem: disk,
        log: () => {},
      }),
    ).toEqual([]);
    expectAsItWas(before, disk);
  });

  test("npm start's memory limits (MemoryBudget.js): said, and OneUptime starts with the limits it has", () => {
    const before = configWith(TEMPLATE);
    const disk = fullDisk();
    const result = applyMemoryBudget({
      path: configPath,
      fileSystem: disk,
      memoryBytes: 8 * GB,
      composeFile: "",
      reportTotal: true,
    });

    expect(result.findings).toEqual([
      expect.objectContaining({
        level: "warn",
        message: expect.stringContaining(
          "Could not size each service's memory limit in config.env (ENOSPC",
        ),
      }),
    ]);
    expectAsItWas(before, disk);
  });

  test("npm start's low-RAM answer (LowRamProfile.js): said, and the full stack starts", async () => {
    const before = configWith(TEMPLATE);
    const disk = fullDisk();
    const offer = await offerLowRamProfile({
      path: configPath,
      fileSystem: disk,
      ask: () => {
        return Promise.resolve("y");
      },
    });

    expect(offer.findings[0].message).toContain(
      "Could not write your answer to config.env (ENOSPC",
    );
    expectAsItWas(before, disk);
  });

  test("npm start's database password (GenerateDatabasePassword.js): throws, which its script says, and config.env keeps its placeholders", () => {
    const before = configWith(TEMPLATE);
    const rendered = {
      name: "oneuptime",
      services: {
        postgres: {
          volumes: [
            {
              type: "volume",
              source: "postgres",
              target: "/var/lib/postgresql/data",
            },
          ],
        },
      },
      volumes: { postgres: { name: "oneuptime_postgres" } },
    };

    onFullDisk((disk) => {
      expect(() => {
        generateDatabasePassword({
          cwd: folder,
          env: { PATH: process.env.PATH },
          log: () => {},
          warn: () => {},
          // A new install: Compose has made no volume yet.
          runDocker: (args) => {
            return args === COMPOSE_CONFIG_COMMAND
              ? { status: 0, stdout: JSON.stringify(rendered), stderr: "" }
              : { status: 0, stdout: "", stderr: "" };
          },
        });
      }).toThrow(expect.objectContaining({ code: "ENOSPC" }));
      expect(disk.failed).toBe(1);
    });
    expectAsItWas(before);
    expect(readSettings(before).get("DATABASE_PASSWORD")).toBe(
      readSettings(fs.readFileSync(configPath, "utf8")).get(
        "DATABASE_PASSWORD",
      ),
    );
  });

  test("configure.sh's merge (MergeEnvTemplate.js): throws, and config.env is as it was", () => {
    const before = configWith("HOST=status.example.com\n");

    fs.writeFileSync(path.join(folder, "config.example.env"), TEMPLATE);

    onFullDisk((disk) => {
      expect(() => {
        mergeEnvTemplate({ cwd: folder, log: () => {} });
      }).toThrow(expect.objectContaining({ code: "ENOSPC" }));
      expect(disk.failed).toBe(1);
    });
    expect(fs.readFileSync(configPath, "utf8")).toBe(before);
    expect(
      fs.readdirSync(folder).filter((name) => {
        return name.startsWith("config.env.");
      }),
    ).toEqual([]);
  });

  test("configure.sh's merge writes nothing when there is nothing to add", () => {
    configWith(TEMPLATE);
    fs.writeFileSync(path.join(folder, "config.example.env"), TEMPLATE);

    onFullDisk((disk) => {
      mergeEnvTemplate({ cwd: folder, log: () => {} });
      expect(disk.failed).toBe(0);
    });
    expect(fs.readFileSync(configPath, "utf8")).toBe(TEMPLATE);
  });

  test("the command that pins APP_TAG (ReplaceValueInConfig.js): says why, exits 1, and config.env is as it was", () => {
    const before = configWith("APP_TAG=release\nHOST=status.example.com\n");
    const said = [];

    onFullDisk((disk) => {
      expect(
        replaceValueInConfig(["APP_TAG", "18.4.0"], {
          path: configPath,
          log: (line) => {
            said.push(line);
          },
        }),
      ).toBe(1);
      expect(disk.failed).toBe(1);
    });
    expect(said).toEqual([
      "config.env could not be changed, so it is as it was: the disk it is on is full (ENOSPC). Free up space on that disk, then run it again.",
    ]);
    expectAsItWas(before);
  });

  test("npm start making config.env from config.example.env (Preflight.js): none is left, rather than one cut short that the next start would take for it", () => {
    fs.writeFileSync(path.join(folder, "config.example.env"), TEMPLATE);

    onFullDisk((disk) => {
      expect(() => {
        prepareConfig(folder);
      }).toThrow(expect.objectContaining({ code: "ENOSPC" }));
      expect(disk.failed).toBe(1);
    });
    expect(fs.existsSync(configPath)).toBe(false);
    expect(leftBeside()).toEqual([]);

    // With room, it is made whole, and private.
    expect(prepareConfig(folder).finding.level).toBe("ok");
    expect(fs.readFileSync(configPath, "utf8")).toBe(TEMPLATE);
    expect(fs.statSync(configPath).mode & 0o077).toBe(0);
  });

  test("npm run rotate-encryption-secret: says config.env is as it was and the key was not rotated, and restarts nothing", async () => {
    const lines = [];
    const composed = [];
    const config = [
      "HOST=status.example.com",
      `ENCRYPTION_SECRET=${"a".repeat(64)}`,
      "",
    ].join("\n");
    const files = new Map([["config.env", config]]);
    const status = await rotateEncryptionSecret(["--apply", "--yes"], {
      configPath: "config.env",
      readFile: (file) => {
        return files.get(file);
      },
      writeFile: (file, contents) => {
        if (file === "config.env") {
          throw Object.assign(
            new Error("ENOSPC: no space left on device, write"),
            { code: "ENOSPC" },
          );
        }

        files.set(file, contents);
      },
      exists: (file) => {
        return files.has(file);
      },
      compose: (args) => {
        composed.push(args.join(" "));
        return 0;
      },
      ask: () => {
        return Promise.resolve("rotate");
      },
      isInteractive: false,
      log: (line) => {
        lines.push(line);
      },
      warn: (line) => {
        lines.push(line);
      },
      now: () => {
        return new Date("2026-12-04T10:20:30.456Z");
      },
      newSecret: () => {
        return "f".repeat(64);
      },
    });

    expect(status).toBe(1);
    expect(files.get("config.env")).toBe(config);
    expect(lines.slice(-1)).toEqual([
      "config.env could not be changed, so it is as it was and ENCRYPTION_SECRET was not rotated: the disk it is on is full (ENOSPC). Free up space on that disk, then run npm run rotate-encryption-secret -- --apply again.",
    ]);
    // Only the dry run ran: nothing restarted on a key config.env does not hold.
    expect(composed).toEqual([
      "run --rm app rotate-encryption-secret --database-only",
    ]);
  });
});

/*
 * The command the upgrade guide and npm run update's messages pin APP_TAG
 * with, `node ./Scripts/Install/ReplaceValueInConfig.js APP_TAG <release>`,
 * which npm run config-to-dev and the other config-to-* scripts set
 * ENVIRONMENT with.
 */
describe("the command that pins APP_TAG (ReplaceValueInConfig.js)", () => {
  const SCRIPT = path.join(INSTALL_DIRECTORY, "ReplaceValueInConfig.js");
  let folder;

  beforeEach(() => {
    folder = fs.mkdtempSync(path.join(os.tmpdir(), "replace-value-"));
  });

  afterEach(() => {
    fs.rmSync(folder, { recursive: true, force: true });
  });

  const pin = (config, args) => {
    if (config !== null) {
      fs.writeFileSync(path.join(folder, "config.env"), config);
    }

    const result = spawnSync(process.execPath, [SCRIPT].concat(args), {
      cwd: folder,
      encoding: "utf8",
    });

    return {
      status: result.status,
      output: `${result.stdout}${result.stderr}`,
      config: fs.existsSync(path.join(folder, "config.env"))
        ? fs.readFileSync(path.join(folder, "config.env"), "utf8")
        : null,
    };
  };

  test("changes the line that sets the setting last, and only that setting's, keeping the rest as it is", () => {
    const result = pin(
      [
        "# APP_TAG=release is the channel",
        "APP_TAG=release",
        "APP_TAG_SUFFIX=keep",
        "HOST=status.example.com",
        "APP_TAG=stable",
        "",
      ].join("\n"),
      ["APP_TAG", "18.4.0"],
    );

    expect(result.status).toBe(0);
    expect(result.output).toBe("");
    expect(result.config).toBe(
      [
        "# APP_TAG=release is the channel",
        "APP_TAG=release",
        "APP_TAG_SUFFIX=keep",
        "HOST=status.example.com",
        "APP_TAG=18.4.0",
        "",
      ].join("\n"),
    );
    expect(readSettings(result.config).get("APP_TAG")).toBe("18.4.0");
  });

  test("a value with an = in it is kept whole, and a line saved on Windows keeps its ending", () => {
    expect(
      pin("HOST=a\r\nGLOBAL_EMAIL_FROM_NAME=x\r\n", [
        "GLOBAL_EMAIL_FROM_NAME",
        "a=b",
      ]).config,
    ).toBe("HOST=a\r\nGLOBAL_EMAIL_FROM_NAME=a=b\r\n");
  });

  test("a setting config.env does not have is added at its end", () => {
    expect(pin("HOST=a", ["ENVIRONMENT", "development"]).config).toBe(
      "HOST=a\nENVIRONMENT=development\n",
    );
  });

  test("without config.env, makes one holding only the setting, private, for npm start to fill in", () => {
    const result = pin(null, ["ENVIRONMENT", "development"]);

    expect(result.status).toBe(0);
    expect(result.config).toBe("ENVIRONMENT=development\n");
    expect(fs.statSync(path.join(folder, "config.env")).mode & 0o077).toBe(0);
  });

  test("without a name or a value: says how to run it, exits 2, and changes nothing", () => {
    const result = pin("APP_TAG=release\n", ["APP_TAG"]);

    expect(result.status).toBe(2);
    expect(result.output).toBe(
      "Give the setting's name and its value: node ./Scripts/Install/ReplaceValueInConfig.js <NAME> <value>\n",
    );
    expect(result.config).toBe("APP_TAG=release\n");
  });

  test("required, as the tests require it, it writes nothing", () => {
    const here = path.join(process.cwd(), "config.env");
    const before = fs.existsSync(here) ? fs.readFileSync(here, "utf8") : null;
    let exported;

    jest.isolateModules(() => {
      exported = require("../../Scripts/Install/ReplaceValueInConfig");
    });

    expect(typeof exported.run).toBe("function");
    expect(fs.existsSync(here) ? fs.readFileSync(here, "utf8") : null).toBe(
      before,
    );
  });
});
