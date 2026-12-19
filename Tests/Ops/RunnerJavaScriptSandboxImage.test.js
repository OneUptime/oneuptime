"use strict";

/**
 * The Runner image installs the JavaScript sandbox a global Runner keeps each
 * step apart with (rust/crates/ou-js-step-sandbox), where the Runner looks for
 * it, owned as it must be.
 *
 * The launcher runs setuid root beside every project's JavaScript steps, and
 * the Runner finds it, its step side and the no-network filter at fixed paths.
 * If the Dockerfile and those paths drift apart, every global Runner quietly
 * runs its steps as its own user and on its network; if a mode loosens, a
 * step's user could run the launcher, or a program could stay setuid that
 * needs no privilege. Neither shows in a unit test, so both are pinned here,
 * for the release's Dockerfile and for Iron Bank's copy of it (Node's
 * packages/Runner/Tests/Utils/JavaScriptSandbox/RunnerJavaScriptSandboxImage.test.ts).
 * The programs themselves, installed so, are run against a step that got out
 * of its interpreter by rust/bins/oneuptime-runner/tests/javascript_sandbox.rs.
 */

const fs = require("fs");
const path = require("path");

const { instructions, parseStages } = require("./Utils/DockerfileTemplate");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

function read(relative) {
  return fs.readFileSync(path.join(REPO_ROOT, relative), "utf8");
}

// The paths the Runner runs, as the crate says them.
const sandboxSource = read("rust/crates/ou-js-step-sandbox/src/lib.rs");

function constant(name) {
  const match = new RegExp(`pub const ${name}: &str = "([^"]+)";`).exec(
    sandboxSource,
  );
  expect(match).not.toBeNull();
  return match[1];
}

const LAUNCHER = constant("LAUNCHER_PATH");
const NO_NETWORK = constant("NO_NETWORK_PATH");
const FOLDER = constant("SANDBOX_DIRECTORY");
const STEP_SIDE = `${FOLDER}/${constant("STEP_SIDE_NAME")}`;

const NAMES = [
  "javascript-sandbox",
  "javascript-sandbox-step",
  "javascript-sandbox-no-network",
];

function lastStage(dockerfile) {
  const stages = parseStages(read(dockerfile));
  return instructions(stages[stages.length - 1].body);
}

// Every command of a stage's RUN instructions, split on &&.
function commandsOf(lines) {
  return lines
    .filter((line) => {
      return line.startsWith("RUN ");
    })
    .flatMap((line) => {
      return line
        .slice("RUN ".length)
        .split(" && ")
        .map((command) => {
          return command.trim();
        });
    });
}

describe("the Runner image's JavaScript sandbox", () => {
  const runtime = lastStage("rust/Dockerfile.runner");
  const commands = commandsOf(runtime);

  test("the paths the Runner runs are the sandbox's folder's", () => {
    for (const program of [LAUNCHER, NO_NETWORK, STEP_SIDE]) {
      expect(path.dirname(program)).toBe(FOLDER);
    }
    expect(NAMES.map((name) => `${FOLDER}/${name}`)).toEqual([
      LAUNCHER,
      STEP_SIDE,
      NO_NETWORK,
    ]);
  });

  test("the builder builds the three programs beside the Runner", () => {
    const builder = instructions(
      parseStages(read("rust/Dockerfile.runner")).find((stage) => {
        return stage.name === "builder";
      }).body,
    );
    const build = builder.find((line) => {
      return line.includes("cargo build --release");
    });

    for (const name of ["oneuptime-runner", ...NAMES]) {
      expect(build).toContain(`--bin ${name}`);
    }
    for (const name of NAMES) {
      expect(
        fs.existsSync(
          path.join(
            REPO_ROOT,
            "rust/bins/oneuptime-runner/src/bin",
            `${name}.rs`,
          ),
        ),
      ).toBe(true);
    }
  });

  test("the image copies each where the Runner runs it", () => {
    for (const name of NAMES) {
      expect(runtime).toContain(
        `COPY --from=builder /src/rust/target/release/${name} ${FOLDER}/${name}`,
      );
    }
  });

  test("the launcher is root's, setuid, run by the nonroot group alone; the step side and the filter are root's, run by all, never setuid", () => {
    expect(commands).toContain(`chown root:nonroot ${LAUNCHER}`);
    expect(commands).toContain(`chmod 4750 ${LAUNCHER}`);
    const owners = commands.find((command) => {
      return command.startsWith("chown root:root ");
    });
    const modes = commands.find((command) => {
      return command.startsWith("chmod 0755 ");
    });
    expect(owners.split(" ").slice(2)).toEqual([FOLDER, STEP_SIDE, NO_NETWORK]);
    expect(modes.split(" ").slice(2)).toEqual([FOLDER, STEP_SIDE, NO_NETWORK]);
    // No other program gets a setuid or setgid bit.
    const special = commands.filter((command) => {
      return /^chmod [0-7]*[2-7][0-7]{3} /.test(command);
    });
    expect(special).toEqual([`chmod 4750 ${LAUNCHER}`]);
  });

  test("and runs each once, as it ships, before the image becomes nonroot's", () => {
    expect(commands).toContain(`{ ${LAUNCHER} 2>/dev/null; test $? -eq 64; }`);
    expect(commands).toContain(`{ ${LAUNCHER} check; test $? -eq 0; }`);
    expect(commands).toContain(`{ ${NO_NETWORK} check; test $? -eq 0; }`);
    const setUp = runtime.findIndex((line) => {
      return line.includes(`chmod 4750 ${LAUNCHER}`);
    });
    expect(setUp).toBeGreaterThan(-1);
    expect(setUp).toBeLessThan(runtime.indexOf("USER 65532:65532"));
  });

  test("Iron Bank's copy brings the folder and owns it the same way, by number", () => {
    const ironBank = lastStage("IronBank/Runner/Dockerfile");
    const ironBankCommands = commandsOf(ironBank);

    expect(ironBank).toContain(`COPY --from=release ${FOLDER} ${FOLDER}`);
    expect(ironBankCommands).toEqual(
      expect.arrayContaining([
        `chown 0:0 ${FOLDER}`,
        `chmod 0755 ${FOLDER}`,
        `chown 0:0 ${STEP_SIDE}`,
        `chmod 0755 ${STEP_SIDE}`,
        `chown 0:0 ${NO_NETWORK}`,
        `chmod 0755 ${NO_NETWORK}`,
        `chown 0:65532 ${LAUNCHER}`,
        `chmod 4750 ${LAUNCHER}`,
      ]),
    );
  });
});
