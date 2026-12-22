"use strict";

/**
 * `npm run adopt-encryption-secret` (Scripts/Install/AdoptEncryptionSecret.js,
 * #13026): the ENCRYPTION_SECRET of a Docker Compose install made its
 * database's, when the key the data was written with is lost for good.
 *
 * Its rules, each tested here:
 *   - without --apply it changes nothing: it runs the dry run in the app
 *     image, says how to adopt the key, and answers with its exit status;
 *   - with --apply it says what adopting does, and asks for adopt to be
 *     typed first (or --yes; with no terminal, it stops), before the app
 *     image changes anything;
 *   - once adopted, it says to take ALLOW_ENCRYPTION_SECRET_MISMATCH out of
 *     config.env when it is there, and never changes config.env itself;
 *   - npm runs it as `adopt-encryption-secret`, `oneuptime` runs it from
 *     anywhere, and the app image has the command it runs there.
 */

const fs = require("fs");
const path = require("path");
const {
  ALLOW_SETTING,
  CONFIRMATION_WORD,
  WHAT_ADOPTING_DOES,
  allowsMismatch,
  parseArgs,
  run,
} = require("../../Scripts/Install/AdoptEncryptionSecret");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const REPO_ROOT = path.resolve(__dirname, "../..");

const KEY = "0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e";

const configWith = (lines) => {
  return ["# OneUptime", "HOST=status.example.com", `ENCRYPTION_SECRET=${KEY}`]
    .concat(lines, [""])
    .join("\n");
};

const DRY_RUN = "run --rm app adopt-encryption-secret --database-only";
const APPLY = "run --rm app adopt-encryption-secret --database-only --apply";

// Every effect run() takes, recorded; compose answers from `answers`.
const fakeEffects = (options = {}) => {
  const files = new Map(
    Object.entries(
      options.files || {
        "config.env": configWith([`${ALLOW_SETTING}=true`]),
      },
    ),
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
          options.typed === undefined ? CONFIRMATION_WORD : options.typed,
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

describe("npm run adopt-encryption-secret", () => {
  test("without --apply, runs the dry run in the app image, changes nothing, and says how to adopt the key", async () => {
    const fake = fakeEffects();

    await expect(run([], fake.effects)).resolves.toBe(0);

    expect(composeCalls(fake.calls)).toEqual([DRY_RUN]);
    expect(fake.calls.some((call) => call[0] === "ask")).toBe(false);
    expect(fake.lines).toContain(
      "To make ENCRYPTION_SECRET the database's key: npm run adopt-encryption-secret -- --apply",
    );
  });

  test("a dry run that fails answers its status, says where to read why, and offers nothing", async () => {
    const fake = fakeEffects({ answers: { [DRY_RUN]: 3 } });

    await expect(run([], fake.effects)).resolves.toBe(3);

    expect(fake.lines).toEqual([
      "The dry run did not finish (the app image exited 3): read what it said above. Nothing was changed. If it did not recognize adopt-encryption-secret, the app image is older than this command: run npm run update first.",
    ]);
  });

  test("with --apply, says what adopting does, and changes nothing unless adopt is typed", async () => {
    const fake = fakeEffects({ typed: "yes" });

    await expect(run(["--apply"], fake.effects)).resolves.toBe(1);

    expect(fake.lines[0]).toBe(WHAT_ADOPTING_DOES);
    expect(WHAT_ADOPTING_DOES).toContain(
      "Do this only when the key the data was written with is lost for good",
    );
    expect(fake.calls).toContainEqual([
      "ask",
      "Type adopt to make ENCRYPTION_SECRET the database's key: ",
    ]);
    expect(composeCalls(fake.calls)).toEqual([]);
    expect(fake.lines).toContain(
      "Nothing was changed: ENCRYPTION_SECRET was not adopted.",
    );
  });

  test("with --apply and adopt typed, the app image adopts the key, and config.env is read, never changed", async () => {
    const fake = fakeEffects({ typed: "  Adopt " });
    const before = fake.files.get("config.env");

    await expect(run(["--apply"], fake.effects)).resolves.toBe(0);

    expect(composeCalls(fake.calls)).toEqual([APPLY]);
    expect(fake.files.get("config.env")).toBe(before);
    expect(fake.lines[fake.lines.length - 1]).toBe(
      "Take ALLOW_ENCRYPTION_SECRET_MISMATCH out of config.env and run npm start: OneUptime then checks ENCRYPTION_SECRET at every start again, and OneUptime Health no longer warns about it.",
    );
  });

  test("once adopted, with no ALLOW_ENCRYPTION_SECRET_MISMATCH to take out, says only what changes", async () => {
    const fake = fakeEffects({
      files: { "config.env": configWith([]) },
    });

    await expect(run(["--apply", "--yes"], fake.effects)).resolves.toBe(0);

    expect(fake.calls.some((call) => call[0] === "ask")).toBe(false);
    expect(fake.lines[fake.lines.length - 1]).toBe(
      "OneUptime checks ENCRYPTION_SECRET at every start again, and OneUptime Health no longer warns about it.",
    );
  });

  test("with --apply and no terminal to ask on, stops unless --yes is given", async () => {
    const fake = fakeEffects({ isInteractive: false });

    await expect(run(["--apply"], fake.effects)).resolves.toBe(1);

    expect(composeCalls(fake.calls)).toEqual([]);
    expect(fake.lines).toContain(
      "Nothing was changed. Run it in a terminal to answer, or add --yes: npm run adopt-encryption-secret -- --apply --yes",
    );

    const withYes = fakeEffects({ isInteractive: false });

    await expect(run(["--apply", "--yes"], withYes.effects)).resolves.toBe(0);
    expect(composeCalls(withYes.calls)).toEqual([APPLY]);
  });

  test("an adoption the app image refuses or fails answers its status, and says where to read why", async () => {
    const fake = fakeEffects({ answers: { [APPLY]: 3 } });

    await expect(run(["--apply"], fake.effects)).resolves.toBe(3);

    expect(fake.lines[fake.lines.length - 1]).toBe(
      "ENCRYPTION_SECRET was not adopted (the app image exited 3): read what it said above. If it did not recognize adopt-encryption-secret, the app image is older than this command: run npm run update first.",
    );
  });

  test("stops when config.env is missing, and an option it does not know is a usage error", async () => {
    const missing = fakeEffects({ files: {} });

    await expect(run(["--apply"], missing.effects)).resolves.toBe(1);
    expect(composeCalls(missing.calls)).toEqual([]);
    expect(missing.lines).toContain(
      "There is no config.env here. Run npm run adopt-encryption-secret from the folder OneUptime was installed in.",
    );

    const unknown = fakeEffects();

    await expect(run(["--force"], unknown.effects)).resolves.toBe(2);
    expect(composeCalls(unknown.calls)).toEqual([]);

    const help = fakeEffects();

    await expect(run(["--help"], help.effects)).resolves.toBe(0);
    expect(composeCalls(help.calls)).toEqual([]);
  });

  test("parseArgs and allowsMismatch read what they are given", () => {
    expect(parseArgs(["--apply", "--yes", "--nope"])).toEqual({
      apply: true,
      yes: true,
      help: false,
      unknown: ["--nope"],
    });
    expect(
      allowsMismatch(readSettings(configWith([`${ALLOW_SETTING}= TRUE `]))),
    ).toBe(true);
    expect(
      allowsMismatch(readSettings(configWith([`${ALLOW_SETTING}=false`]))),
    ).toBe(false);
    expect(allowsMismatch(readSettings(configWith([])))).toBe(false);
  });
});

describe("how it is run", () => {
  test("npm runs it as adopt-encryption-secret, and oneuptime runs it from anywhere", () => {
    const scripts = JSON.parse(
      fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
    ).scripts;

    expect(scripts["adopt-encryption-secret"]).toBe(
      "node ./Scripts/Install/AdoptEncryptionSecret.js",
    );

    const {
      OPERATOR_SCRIPTS,
    } = require("../../Scripts/Install/OneUptimeCommand");

    expect(OPERATOR_SCRIPTS).toContain("adopt-encryption-secret");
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

    expect(encryptionSecret).toContain("pub struct AdoptEncryptionSecretArgs");
    expect(encryptionSecret).toContain("pub async fn run_adopt(");
    expect(opsDispatch).toContain("adopt-encryption-secret");
    expect(dockerfile).toContain('ENTRYPOINT ["/usr/local/bin/oneuptime"]');
  });
});
