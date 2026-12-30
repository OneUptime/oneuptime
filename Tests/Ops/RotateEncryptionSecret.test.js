"use strict";

/**
 * `npm run rotate-encryption-secret` (Scripts/Install/RotateEncryptionSecret.js,
 * #12875): a new ENCRYPTION_SECRET for a Docker Compose install that holds
 * data, without making what it stores unreadable.
 *
 * Its rules, each tested here:
 *   - without --apply it changes nothing: it runs the dry run in the app
 *     image, and answers with its exit status;
 *   - with --apply, before anything changes, the dry run must pass, and the
 *     operator must type the word (or pass --yes; with no terminal, it stops);
 *   - config.env is copied beside itself first, then holds a new random key
 *     as ENCRYPTION_SECRET and the old one as ENCRYPTION_SECRET_PREVIOUS,
 *     every other line as written;
 *   - OneUptime is restarted with both keys before anything is re-encrypted,
 *     and the rotation runs after it;
 *   - run again, with both keys in config.env already, it carries on: no new
 *     key, no question, straight to the restart and the rotation;
 *   - npm runs it as `rotate-encryption-secret`, and the app image has the
 *     command it runs there.
 */

const fs = require("fs");
const path = require("path");
const {
  FILE_SETTING,
  PREVIOUS_FILE_SETTING,
  PREVIOUS_SETTING,
  SETTING,
  UNSET_SECRET,
  backupPathOf,
  generateSecret,
  run,
  stateOf,
  withSetting,
} = require("../../Scripts/Install/RotateEncryptionSecret");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const REPO_ROOT = path.resolve(__dirname, "../..");

const OLD_KEY =
  "0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e";
const NEW_KEY = "f".repeat(64);

const CONFIG = [
  "# OneUptime",
  "HOST=status.example.com",
  "ONEUPTIME_SECRET=cluster-key",
  `ENCRYPTION_SECRET=${OLD_KEY}`,
  'GLOBAL_PROBE_1_DESCRIPTION="Global probe to monitor oneuptime resources"',
  "",
].join("\n");

// Every effect run() takes, recorded; compose answers from `answers`.
const fakeEffects = (options = {}) => {
  const files = new Map(
    Object.entries(options.files || { "config.env": CONFIG }),
  );
  const calls = [];
  const lines = [];
  const answers = options.answers || {};

  return {
    files,
    calls,
    lines,
    effects: {
      configPath: "config.env",
      readFile: (file) => {
        calls.push(["read", file]);
        return files.get(file);
      },
      writeFile: (file, contents) => {
        calls.push(["write", file]);
        files.set(file, contents);
      },
      exists: (file) => {
        return files.has(file);
      },
      compose: (args) => {
        const command = args.join(" ");
        calls.push(["compose", command]);
        const answer = answers[command];
        return typeof answer === "number" ? answer : 0;
      },
      ask: (question) => {
        calls.push(["ask", question]);
        return Promise.resolve(
          options.typed === undefined ? "rotate" : options.typed,
        );
      },
      isInteractive:
        options.isInteractive === undefined ? true : options.isInteractive,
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
        return NEW_KEY;
      },
    },
  };
};

const composeCalls = (calls) => {
  return calls
    .filter((call) => {
      return call[0] === "compose";
    })
    .map((call) => {
      return call[1];
    });
};

describe("npm run rotate-encryption-secret", () => {
  test("without --apply, runs the dry run in the app image and changes nothing", async () => {
    const fake = fakeEffects({
      answers: { "run --rm app rotate-encryption-secret --database-only": 3 },
    });

    await expect(run([], fake.effects)).resolves.toBe(3);
    expect(composeCalls(fake.calls)).toEqual([
      "run --rm app rotate-encryption-secret --database-only",
    ]);
    expect(
      fake.calls.filter((call) => {
        return call[0] === "write";
      }),
    ).toEqual([]);
    expect(fake.files.get("config.env")).toBe(CONFIG);
  });

  test("with --apply, stops before changing anything when the dry run does not pass", async () => {
    const fake = fakeEffects({
      answers: { "run --rm app rotate-encryption-secret --database-only": 3 },
    });

    await expect(run(["--apply"], fake.effects)).resolves.toBe(3);
    expect(composeCalls(fake.calls)).toEqual([
      "run --rm app rotate-encryption-secret --database-only",
    ]);
    expect(fake.files.get("config.env")).toBe(CONFIG);
    expect(fake.lines.join("\n")).toContain("nothing was changed");
  });

  test("with --apply, asks first, and changes nothing unless the word is typed", async () => {
    const fake = fakeEffects({ typed: "yes" });

    await expect(run(["--apply"], fake.effects)).resolves.toBe(1);
    expect(
      fake.calls.some((call) => {
        return call[0] === "ask";
      }),
    ).toBe(true);
    expect(fake.files.get("config.env")).toBe(CONFIG);
    expect(composeCalls(fake.calls)).toEqual([
      "run --rm app rotate-encryption-secret --database-only",
    ]);
  });

  test("with --apply and no terminal to ask on, stops unless --yes is given", async () => {
    const fake = fakeEffects({ isInteractive: false });

    await expect(run(["--apply"], fake.effects)).resolves.toBe(1);
    expect(fake.files.get("config.env")).toBe(CONFIG);
    expect(fake.lines.join("\n")).toContain("--apply --yes");
  });

  test("with --apply, copies config.env, sets both keys, restarts OneUptime, then re-encrypts", async () => {
    const fake = fakeEffects();

    await expect(run(["--apply"], fake.effects)).resolves.toBe(0);

    const backupPath =
      "config.env.before-encryption-secret-rotation-20261204T102030";
    expect(fake.files.get(backupPath)).toBe(CONFIG);

    const rotated = fake.files.get("config.env");
    const settings = readSettings(rotated);

    expect(settings.get(SETTING)).toBe(NEW_KEY);
    expect(settings.get(PREVIOUS_SETTING)).toBe(OLD_KEY);
    expect(rotated.split("\n")).toEqual([
      "# OneUptime",
      "HOST=status.example.com",
      "ONEUPTIME_SECRET=cluster-key",
      `ENCRYPTION_SECRET=${NEW_KEY}`,
      `ENCRYPTION_SECRET_PREVIOUS=${OLD_KEY}`,
      'GLOBAL_PROBE_1_DESCRIPTION="Global probe to monitor oneuptime resources"',
      "",
    ]);

    // The copy before the change, the restart before the re-encryption.
    const order = fake.calls
      .filter((call) => {
        return call[0] !== "read" && call[0] !== "ask";
      })
      .map((call) => {
        return call.join(" ");
      });

    expect(order).toEqual([
      "compose run --rm app rotate-encryption-secret --database-only",
      `write ${backupPath}`,
      "write config.env",
      "compose up --remove-orphans -d",
      "compose run --rm app rotate-encryption-secret --database-only --apply",
    ]);
  });

  test("--yes rotates without asking", async () => {
    const fake = fakeEffects({ isInteractive: false });

    await expect(run(["--apply", "--yes"], fake.effects)).resolves.toBe(0);
    expect(
      fake.calls.some((call) => {
        return call[0] === "ask";
      }),
    ).toBe(false);
    expect(readSettings(fake.files.get("config.env")).get(SETTING)).toBe(
      NEW_KEY,
    );
  });

  test("run again with both keys in config.env, carries on: no new key, no question", async () => {
    const begun = withSetting(
      withSetting(CONFIG, SETTING, NEW_KEY),
      PREVIOUS_SETTING,
      OLD_KEY,
      SETTING,
    );
    const fake = fakeEffects({ files: { "config.env": begun } });

    await expect(run(["--apply"], fake.effects)).resolves.toBe(0);
    expect(fake.files.get("config.env")).toBe(begun);
    expect(
      fake.calls.some((call) => {
        return call[0] === "ask" || call[0] === "write";
      }),
    ).toBe(false);
    expect(composeCalls(fake.calls)).toEqual([
      "up --remove-orphans -d",
      "run --rm app rotate-encryption-secret --database-only --apply",
    ]);
  });

  test("a rotation that does not finish says to run it again, and answers its status", async () => {
    const fake = fakeEffects({
      answers: {
        "run --rm app rotate-encryption-secret --database-only --apply": 4,
      },
    });

    await expect(run(["--apply", "--yes"], fake.effects)).resolves.toBe(4);
    expect(fake.lines.join("\n")).toContain(
      "run npm run rotate-encryption-secret -- --apply again",
    );
  });

  test("stops when config.env is missing, or holds the same key twice", async () => {
    const missing = fakeEffects({ files: {} });
    await expect(run(["--apply"], missing.effects)).resolves.toBe(1);
    expect(composeCalls(missing.calls)).toEqual([]);

    const same = fakeEffects({
      files: {
        "config.env": `${CONFIG}${PREVIOUS_SETTING}=${OLD_KEY}\n`,
      },
    });
    await expect(run(["--apply"], same.effects)).resolves.toBe(1);
    expect(composeCalls(same.calls)).toEqual([]);
  });

  test("an option it does not know is a usage error, and changes nothing", async () => {
    const fake = fakeEffects();
    await expect(run(["--force"], fake.effects)).resolves.toBe(2);
    expect(fake.calls).toEqual([]);
  });
});

describe("with ENCRYPTION_SECRET read from a file, ENCRYPTION_SECRET_FILE (#12881)", () => {
  // config.env holds no key: the app reads it from the file, a Docker secret.
  const FROM_FILE = withSetting(
    withSetting(CONFIG, SETTING, ""),
    FILE_SETTING,
    "/run/secrets/encryption_secret",
    SETTING,
  );

  /*
   * Rotated as config.env holds it, the new key would be written where the
   * app does not read it, and the rotation would say it was done (#12881).
   */
  test("--apply changes nothing, runs nothing, and says what rotating breaks and how to rotate a key kept in a file", async () => {
    const fake = fakeEffects({ files: { "config.env": FROM_FILE } });

    await expect(run(["--apply", "--yes"], fake.effects)).resolves.toBe(1);
    expect(fake.files.get("config.env")).toBe(FROM_FILE);
    expect(
      fake.calls.filter((call) => {
        return call[0] !== "read";
      }),
    ).toEqual([]);
    expect(fake.lines[0]).toBe(
      "ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE in config.env names, and this command writes only config.env: nothing was changed.",
    );
    expect(fake.lines.join("\n")).toContain(
      "Rotating ENCRYPTION_SECRET signs every user out and voids every two-factor backup code",
    );
    expect(fake.lines[fake.lines.length - 1]).toBe(
      "To rotate it: copy the key that file holds now into a second secret file and set ENCRYPTION_SECRET_PREVIOUS_FILE in config.env to its path (or set ENCRYPTION_SECRET_PREVIOUS in config.env to the key), put a new key in the file ENCRYPTION_SECRET_FILE names (openssl rand -hex 32 makes one), then run npm run rotate-encryption-secret -- --apply again. It restarts OneUptime with both keys, and encrypts every stored value again with the new one.",
    );
  });

  test("with ENCRYPTION_SECRET_FILE and ENCRYPTION_SECRET_PREVIOUS_FILE set, carries on without putting either key in config.env (#13039)", async () => {
    const previousFile = "/run/secrets/encryption_secret_previous";
    const begun = `${FROM_FILE}${PREVIOUS_FILE_SETTING}=${previousFile}\n`;
    const fake = fakeEffects({ files: { "config.env": begun } });

    await expect(run(["--apply"], fake.effects)).resolves.toBe(0);
    expect(fake.files.get("config.env")).toBe(begun);
    expect(
      fake.calls.some((call) => {
        return call[0] === "ask" || call[0] === "write";
      }),
    ).toBe(false);
    expect(composeCalls(fake.calls)).toEqual([
      "up --remove-orphans -d",
      "run --rm app rotate-encryption-secret --database-only --apply",
    ]);
    expect(fake.lines[0]).toBe(
      `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret and ENCRYPTION_SECRET_PREVIOUS from ${previousFile}: carrying on with the rotation they began.`,
    );
    expect(fake.lines[fake.lines.length - 1]).toBe(
      `ENCRYPTION_SECRET is rotated. Keep ENCRYPTION_SECRET_PREVIOUS_FILE in config.env (and the file ${previousFile}) until npm run rotate-encryption-secret lists nothing left to hash again (or you have reissued what it lists), then take ENCRYPTION_SECRET_PREVIOUS_FILE out of config.env, remove the old key file, and run npm start.`,
    );
  });

  test("stops when ENCRYPTION_SECRET_FILE and ENCRYPTION_SECRET_PREVIOUS_FILE name the same file (#13039)", async () => {
    const sameFile = `${FROM_FILE}${PREVIOUS_FILE_SETTING}=/run/secrets/encryption_secret\n`;
    const fake = fakeEffects({ files: { "config.env": sameFile } });

    await expect(run(["--apply", "--yes"], fake.effects)).resolves.toBe(1);
    expect(composeCalls(fake.calls)).toEqual([]);
    expect(fake.lines[0]).toBe(
      "ENCRYPTION_SECRET_PREVIOUS_FILE in config.env is the same file as ENCRYPTION_SECRET_FILE (/run/secrets/encryption_secret). Point ENCRYPTION_SECRET_PREVIOUS_FILE at a file holding the previous key, or take ENCRYPTION_SECRET_PREVIOUS_FILE out.",
    );
  });

  test("with plain ENCRYPTION_SECRET and ENCRYPTION_SECRET_PREVIOUS_FILE set, carries on and ignores an unused ENCRYPTION_SECRET_PREVIOUS line (#13039)", async () => {
    const previousFile = "/run/secrets/encryption_secret_previous";
    const begun = `${CONFIG}${PREVIOUS_SETTING}=${OLD_KEY}\n${PREVIOUS_FILE_SETTING}=${previousFile}\n`;

    expect(stateOf(readSettings(begun))).toEqual({
      state: "continue",
      current: OLD_KEY,
      previous: OLD_KEY,
      previousFile,
    });

    const fake = fakeEffects({ files: { "config.env": begun } });
    await expect(run(["--apply"], fake.effects)).resolves.toBe(0);
    expect(composeCalls(fake.calls)).toEqual([
      "up --remove-orphans -d",
      "run --rm app rotate-encryption-secret --database-only --apply",
    ]);
    expect(fake.lines[0]).toBe(
      `config.env holds ENCRYPTION_SECRET, and ENCRYPTION_SECRET_PREVIOUS is read from ${previousFile}: carrying on with the rotation they began.`,
    );
  });

  test("an ENCRYPTION_SECRET line config.env still has, not used, is not compared with ENCRYPTION_SECRET_PREVIOUS", () => {
    expect(
      stateOf(
        readSettings(
          `ENCRYPTION_SECRET=${OLD_KEY}\nENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret\nENCRYPTION_SECRET_PREVIOUS=${OLD_KEY}\n`,
        ),
      ),
    ).toEqual({ state: "continue", current: OLD_KEY, previous: OLD_KEY });
  });

  test("without --apply, the dry run still runs in the app image, which reads the file", async () => {
    const fake = fakeEffects({ files: { "config.env": FROM_FILE } });

    await expect(run([], fake.effects)).resolves.toBe(0);
    expect(composeCalls(fake.calls)).toEqual([
      "run --rm app rotate-encryption-secret --database-only",
    ]);
  });

  test("with the new key in the file and ENCRYPTION_SECRET_PREVIOUS set, carries on: restarts with both keys and re-encrypts, writing nothing", async () => {
    const begun = `${FROM_FILE}${PREVIOUS_SETTING}=${OLD_KEY}\n`;
    const fake = fakeEffects({ files: { "config.env": begun } });

    await expect(run(["--apply"], fake.effects)).resolves.toBe(0);
    expect(fake.files.get("config.env")).toBe(begun);
    expect(
      fake.calls.some((call) => {
        return call[0] === "ask" || call[0] === "write";
      }),
    ).toBe(false);
    expect(composeCalls(fake.calls)).toEqual([
      "up --remove-orphans -d",
      "run --rm app rotate-encryption-secret --database-only --apply",
    ]);
    expect(fake.lines[0]).toBe(
      "config.env holds ENCRYPTION_SECRET_PREVIOUS, and ENCRYPTION_SECRET is read from /run/secrets/encryption_secret: carrying on with the rotation they began.",
    );
  });
  test("preserves quoted ENCRYPTION_SECRET with $ and # verbatim in ENCRYPTION_SECRET_PREVIOUS", async () => {
    const quotedConfig = [
      "HOST=oneuptime.example.com",
      "ENCRYPTION_SECRET='my$secret #1'",
      "",
    ].join("\n");
    const fake = fakeEffects({ files: { "config.env": quotedConfig } });

    await expect(run(["--apply", "--yes"], fake.effects)).resolves.toBe(0);
    expect(fake.files.get("config.env")).toContain(
      "ENCRYPTION_SECRET_PREVIOUS='my$secret #1'\n",
    );
  });
});

describe("its parts", () => {
  test("withSetting replaces the line that wins, or adds one after another, or at the end", () => {
    expect(withSetting("A=1\nB=2\nA=3\n", "A", "x")).toBe("A=1\nB=2\nA=x\n");
    expect(withSetting("A=1\nB=2\n", "C", "x", "A")).toBe("A=1\nC=x\nB=2\n");
    expect(withSetting("A=1", "C", "x")).toBe("A=1\nC=x\n");
    expect(withSetting("# C=commented\nA=1\n", "C", "x")).toBe(
      "# C=commented\nA=1\nC=x\n",
    );
    expect(withSetting("export A=1\n", "A", "x")).toBe("A=x\n");
  });

  test("stateOf: a new rotation, one begun, or the same key twice", () => {
    expect(stateOf(readSettings(CONFIG))).toEqual({
      state: "start",
      current: OLD_KEY,
    });
    expect(stateOf(readSettings("HOST=x\n"))).toEqual({
      state: "start",
      current: UNSET_SECRET,
    });
    expect(
      stateOf(
        readSettings(
          `ENCRYPTION_SECRET=${NEW_KEY}\nENCRYPTION_SECRET_PREVIOUS=${OLD_KEY}\n`,
        ),
      ),
    ).toEqual({ state: "continue", current: NEW_KEY, previous: OLD_KEY });
    expect(
      stateOf(
        readSettings(
          `ENCRYPTION_SECRET=${OLD_KEY}\nENCRYPTION_SECRET_PREVIOUS=${OLD_KEY}\n`,
        ),
      ).state,
    ).toBe("problem");
  });

  test("a new key is 256 random bits, as hex", () => {
    const one = generateSecret();
    expect(one).toMatch(/^[0-9a-f]{64}$/);
    expect(generateSecret()).not.toBe(one);
  });

  test("the copy of config.env is named for when it was made", () => {
    expect(
      backupPathOf("config.env", new Date("2026-01-02T03:04:05.678Z")),
    ).toBe("config.env.before-encryption-secret-rotation-20260102T030405");
  });
});

describe("how it is run", () => {
  test("npm runs it as rotate-encryption-secret", () => {
    const scripts = JSON.parse(
      fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
    ).scripts;

    expect(scripts["rotate-encryption-secret"]).toBe(
      "node ./Scripts/Install/RotateEncryptionSecret.js",
    );
  });

  test("the app image has the command it runs there, and keeps what it needs", () => {
    const encryptionSecret = fs.readFileSync(
      path.join(REPO_ROOT, "rust/crates/ou-ops/src/encryption_secret.rs"),
      "utf8",
    );
    const opsDispatch = fs.readFileSync(
      path.join(REPO_ROOT, "rust/bins/oneuptime/src/ops.rs"),
      "utf8",
    );
    const dockerfile = fs.readFileSync(
      path.join(REPO_ROOT, "rust/Dockerfile.app"),
      "utf8",
    );

    expect(encryptionSecret).toContain("pub struct RotateEncryptionSecretArgs");
    expect(encryptionSecret).toContain("pub async fn run_rotate(");
    expect(opsDispatch).toContain("rotate-encryption-secret");
    expect(dockerfile).toContain('ENTRYPOINT ["/usr/local/bin/oneuptime"]');
  });

  test("Docker Compose gives OneUptime ENCRYPTION_SECRET_PREVIOUS, empty unless set, and ENCRYPTION_SECRET_PREVIOUS_FILE by name", () => {
    const compose = fs.readFileSync(
      path.join(REPO_ROOT, "docker-compose.base.yml"),
      "utf8",
    );

    expect(compose).toContain(
      "ENCRYPTION_SECRET_PREVIOUS: ${ENCRYPTION_SECRET_PREVIOUS:-}",
    );
    expect(compose).toContain("  ENCRYPTION_SECRET_PREVIOUS_FILE:\n");
  });
});
