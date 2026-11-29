"use strict";

/**
 * A bash the Ops tests start to run a command string reads no rc file
 * (#11299).
 *
 * A bash that runs a command string (`bash -c ...`) and is not interactive
 * reads /etc/bash.bashrc and ~/.bashrc anyway when it thinks rshd or sshd
 * started it: when its stdin is a socket, or (where bash is built with
 * SSH_SOURCE_BASHRC, as on Debian and Ubuntu) SSH_CLIENT is set, and it is
 * the top-level shell (no SHLVL, or SHLVL 0, in its environment). Node hands
 * a child its piped stdin as one end of a socket pair, and a test that gives
 * the child an environment of its own gives it no SHLVL, so such a test's
 * bash runs whatever the machine's rc files say first. Ubuntu's
 * /etc/bash.bashrc begins `[ -z "$PS1" ] && return`, which under `-u` fails:
 * the README's uninstall without Docker, run with `bash -euo pipefail -c`,
 * printed "/etc/bash.bashrc: line 7: PS1: unbound variable" on a development
 * machine, and passed in CI. What a test checks then depends on how the
 * machine running it is set up, not on what it runs.
 *
 * `--norc` turns that off, and costs nothing where it would not have
 * happened. So every Ops test that starts bash to run a command string
 * passes `--norc` first: bash reads long options only before its one-letter
 * ones, and refuses one after them ("--: invalid option"). A closed stdin
 * would do for a test that feeds the command nothing, but not for one that
 * does. BASH_ENV is a file a shell is told to read, not one it reads on its
 * own, and a bash that runs a script rather than a command string never
 * takes this path.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const ts = require("typescript");

const OPS_DIR = __dirname;
const SPAWNERS = new Set(["spawnSync", "spawn", "execFileSync", "execFile"]);

function sourcesUnder(directory) {
  const found = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (entry.name === "node_modules" || entry.name.startsWith(".")) {
      continue;
    }

    const full = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      found.push(...sourcesUnder(full));
    } else if (entry.name.endsWith(".js")) {
      found.push(full);
    }
  }

  return found.sort();
}

function stringOf(node) {
  if (
    node &&
    (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node))
  ) {
    return node.text;
  }

  return null;
}

// "bash", "/bin/bash", "/usr/bin/bash", or which("bash").
function startsBash(node) {
  const program = stringOf(node);

  if (program !== null) {
    return path.posix.basename(program) === "bash";
  }

  return (
    ts.isCallExpression(node) &&
    node.arguments.length === 1 &&
    stringOf(node.arguments[0]) === "bash"
  );
}

/*
 * The array literals an argument list can be: the list itself, either side
 * of `cond ? [...] : [...]`, or the array a name in the same file is
 * declared as. Anything else is not read.
 */
function argumentListsOf(node, declarations) {
  if (!node) {
    return [];
  }

  if (ts.isArrayLiteralExpression(node)) {
    return [node];
  }

  if (ts.isParenthesizedExpression(node)) {
    return argumentListsOf(node.expression, declarations);
  }

  if (ts.isConditionalExpression(node)) {
    return [
      ...argumentListsOf(node.whenTrue, declarations),
      ...argumentListsOf(node.whenFalse, declarations),
    ];
  }

  if (ts.isIdentifier(node) && declarations.has(node.text)) {
    return argumentListsOf(declarations.get(node.text), new Map());
  }

  return [];
}

/*
 * How bash reads an argument list's options: whether it runs a command
 * string (an option cluster that holds `c`) and whether --norc comes before
 * the one-letter options. Each `o` or `O` in a cluster takes the argument
 * after it as its option's name (`-euo pipefail`). Options end at the first
 * argument that is not one, at `--`, and at anything this cannot read (a
 * spread, a variable).
 */
function optionsOf(list) {
  let runsCommandString = false;
  let noRc = false;
  let longOptionsDone = false;

  for (let index = 0; index < list.elements.length; index++) {
    const option = stringOf(list.elements[index]);

    if (option === null || option === "--" || !/^[-+]/.test(option)) {
      break;
    }

    if (option.startsWith("--")) {
      if (option === "--norc" && !longOptionsDone) {
        noRc = true;
      }
      continue;
    }

    longOptionsDone = true;

    if (option.startsWith("-") && option.includes("c")) {
      runsCommandString = true;
    }

    index += (option.match(/[oO]/g) || []).length;
  }

  return { runsCommandString, noRc };
}

/*
 * Every place a source starts bash to run a command string: its line, and
 * whether it passes --norc where bash reads it.
 */
function commandStringBashesOf(file, source) {
  const sourceFile = ts.createSourceFile(
    file,
    source,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.JS,
  );
  const declarations = new Map();
  const found = [];

  function collect(node) {
    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.initializer &&
      ts.isArrayLiteralExpression(node.initializer)
    ) {
      declarations.set(node.name.text, node.initializer);
    }

    ts.forEachChild(node, collect);
  }

  function visit(node) {
    if (ts.isCallExpression(node) && node.arguments.length >= 1) {
      const callee = ts.isPropertyAccessExpression(node.expression)
        ? node.expression.name.text
        : ts.isIdentifier(node.expression)
          ? node.expression.text
          : null;

      if (SPAWNERS.has(callee) && startsBash(node.arguments[0])) {
        for (const list of argumentListsOf(node.arguments[1], declarations)) {
          const options = optionsOf(list);

          if (options.runsCommandString) {
            found.push({
              line:
                sourceFile.getLineAndCharacterOfPosition(
                  node.getStart(sourceFile),
                ).line + 1,
              noRc: options.noRc,
            });
          }
        }
      }
    }

    ts.forEachChild(node, visit);
  }

  collect(sourceFile);
  visit(sourceFile);

  return found;
}

describe("the reader of bash spawns", () => {
  test("finds each bash that runs a command string, and whether it reads no rc file", () => {
    const source = [
      'const { spawnSync, execFileSync } = require("child_process");',
      'spawnSync("bash", ["-euo", "pipefail", "-c", block]);',
      'spawnSync("bash", ["--norc", "-euo", "pipefail", "-c", block]);',
      'execFileSync("/bin/bash", ["-ec", script], { input });',
      'child_process.spawn("bash", ["-e", "-o", "pipefail", "-c", script]);',
      'spawnSync(which("bash"), ["-c", "true"]);',
      'spawnSync("bash", viaStdin ? ["-s"] : ["-c", script]);',
      'const ARGS = ["--norc", "-c", script];',
      'spawnSync("bash", ARGS);',
      'spawnSync("bash", ["--norc", "-O", "extglob", "-c", script]);',
      "// The ones below run a script, check its syntax, are not bash, or are not read.",
      'spawnSync("bash", [script, "-c", "positional"]);',
      'spawnSync("bash", ["-n", script]);',
      'spawnSync("sh", ["-c", script]);',
      'spawnSync("bash", ["-c"].concat(rest));',
      "// --norc after a one-letter option is one bash refuses.",
      'spawnSync("bash", ["-e", "--norc", "-c", script]);',
    ].join("\n");

    expect(commandStringBashesOf("Sample.test.js", source)).toEqual([
      { line: 2, noRc: false },
      { line: 3, noRc: true },
      { line: 4, noRc: false },
      { line: 5, noRc: false },
      { line: 6, noRc: false },
      { line: 7, noRc: false },
      { line: 9, noRc: true },
      { line: 10, noRc: true },
      { line: 17, noRc: false },
    ]);
  });
});

describe("a bash the Ops tests start to run a command string reads no rc file", () => {
  /*
   * What the machine's rc files would do, on a machine set up the way the
   * one that failed was: a top-level shell (the environment has no SHLVL),
   * its stdin a socket (as Node's piped stdin is). HOME points at a
   * ~/.bashrc of the test's own, which says when it is read.
   */
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-bash-rc-"));
  fs.writeFileSync(
    path.join(home, ".bashrc"),
    'echo "read ~/.bashrc" >&2\n',
    "utf8",
  );
  const topLevel = { PATH: process.env.PATH, HOME: home };

  afterAll(() => {
    fs.rmSync(home, { recursive: true, force: true });
  });

  test("bash -c reads ~/.bashrc when its stdin is a socket (so what this guards against happens here)", () => {
    const result = spawnSync("bash", ["-c", "true"], {
      env: topLevel,
      encoding: "utf8",
    });

    expect(result.status).toBe(0);
    expect(result.stderr).toContain("read ~/.bashrc");
  });

  test("with --norc it reads none, -u and a socket stdin included", () => {
    const result = spawnSync(
      "bash",
      ["--norc", "-euo", "pipefail", "-c", 'printf "%s" "ran"'],
      { env: topLevel, encoding: "utf8" },
    );

    expect({
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
    }).toEqual({ status: 0, stdout: "ran", stderr: "" });
  });

  test("every Ops test that starts one passes --norc first", () => {
    const found = [];
    const missing = [];

    for (const file of sourcesUnder(OPS_DIR)) {
      const source = fs.readFileSync(file, "utf8");

      // This file's bash without --norc above is what the rest are kept from.
      if (file === __filename || !/\bbash\b/.test(source)) {
        continue;
      }

      for (const bash of commandStringBashesOf(file, source)) {
        found.push(bash);

        if (!bash.noRc) {
          missing.push(
            `${path.relative(OPS_DIR, file).split(path.sep).join("/")}:${bash.line}: pass "--norc" first, before bash's other options`,
          );
        }
      }
    }

    // 38 when this was written: far fewer, and the reader has stopped
    // finding them.
    expect(found.length).toBeGreaterThan(30);
    expect(missing).toEqual([]);
  });
});
