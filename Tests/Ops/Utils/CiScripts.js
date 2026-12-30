"use strict";

/**
 * What the workflows run of the repository's npm scripts, for the tests that
 * hold CI to running something, or to not running it: each step's npm scripts
 * with the folder they run in, what those scripts run in turn, and the jest
 * command lines. The commands are read, not run.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const { stepCommand, stepWorkingDirectory } = require("./WorkflowStep");

const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
const WORKFLOWS_DIR = path.join(REPO_ROOT, ".github", "workflows");

/*
 * A shell command's simple commands, in order: split on newlines (and the
 * backslash line continuations joined first), ;, &&, || and |, outside
 * quotes. Parentheses around a subshell are dropped, and runs of whitespace
 * read as one space.
 */
function simpleCommands(command) {
  const text = command.replace(/\\\r?\n/g, " ");
  const parts = [];
  let current = "";
  let quote = null;

  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quote) {
      current += c;
      if (c === quote) {
        quote = null;
      }
    } else if (c === "'" || c === '"') {
      quote = c;
      current += c;
    } else if (c === "\n" || c === ";") {
      parts.push(current);
      current = "";
    } else if ((c === "&" || c === "|") && text[i + 1] === c) {
      parts.push(current);
      current = "";
      i++;
    } else if (c === "|") {
      parts.push(current);
      current = "";
    } else {
      current += c;
    }
  }
  parts.push(current);

  return parts
    .map((part) => {
      return part
        .replace(/\s+/g, " ")
        .trim()
        .replace(/^\(+/, "")
        .replace(/\)+$/, "")
        .trim();
    })
    .filter(Boolean);
}

// A simple command's words, with the quotes around a word removed.
function wordsOf(simple) {
  return (simple.match(/"[^"]*"|'[^']*'|\S+/g) || []).map((word) => {
    return word.replace(/^(["'])([\s\S]*)\1$/, "$2");
  });
}

// The npm script a command runs: `npm test`, `npm run <name>`; null otherwise.
function npmScriptOf(words) {
  if (words[0] !== "npm") {
    return null;
  }
  const rest = words.slice(1).filter((word) => {
    return !/^-/.test(word);
  });
  if (["test", "t", "tst"].includes(rest[0])) {
    return "test";
  }
  if (["run", "run-script", "rum", "urn"].includes(rest[0])) {
    return rest[1] || null;
  }
  return null;
}

// Whether a command runs jest: `jest`, `npx jest`, `node .../.bin/jest`, ...
function runsJest(words) {
  return words.some((word) => {
    return /(^|\/)jest(\.js)?$/.test(word);
  });
}

/*
 * The npm command `docker run` starts in a container that works in the
 * checkout, mounted into it from `directory` with --volume "$PWD:<path>", and
 * the folder it works in. null for every other command: a container without
 * that has files of its own.
 */
function inMountedCheckout(words, directory) {
  const mount = words
    .map((word) => {
      return /^\$PWD:([^:]+)/.exec(word);
    })
    .find(Boolean);
  const workdir = words[words.indexOf("--workdir") + 1];
  const npm = words.indexOf("npm");
  if (
    words[0] !== "docker" ||
    words[1] !== "run" ||
    directory === null ||
    !mount ||
    npm === -1 ||
    !`${workdir}/`.startsWith(`${mount[1]}/`)
  ) {
    return null;
  }
  return {
    command: words.slice(npm).join(" "),
    directory: path.posix.join(directory, workdir.slice(mount[1].length + 1)),
  };
}

/*
 * What a shell command run in `directory` (relative to the root, "" for the
 * root) starts: each npm script with the directory it runs in, and each jest
 * command line. `cd` moves the directory of the commands after it, as in the
 * shell; after a `cd` this cannot follow (an absolute path or a variable),
 * scripts are listed as unresolved instead.
 */
function runsOf(command, directory) {
  const runs = { scripts: [], jest: [], unresolved: [] };
  let current = directory;

  for (const simple of simpleCommands(command)) {
    const words = wordsOf(simple);
    while (words.length > 0 && /^[A-Za-z_][A-Za-z0-9_]*=/.test(words[0])) {
      words.shift();
    }
    if (words.length === 0) {
      continue;
    }

    if (words[0] === "cd") {
      const target = words[1] || "";
      current =
        current === null ||
        target === "" ||
        /^[/~$-]/.test(target) ||
        target.includes("$")
          ? null
          : path.posix.normalize(path.posix.join(current || ".", target));
      if (current === ".") {
        current = "";
      }
      continue;
    }

    const inside = inMountedCheckout(words, current);
    if (inside) {
      const { scripts, jest } = runsOf(inside.command, inside.directory);
      runs.scripts.push(...scripts);
      runs.jest.push(...jest);
      continue;
    }

    const script = npmScriptOf(words);
    if (script) {
      if (current === null || script.includes("$")) {
        runs.unresolved.push(simple);
      } else {
        runs.scripts.push({ directory: current, script, command: simple });
      }
    } else if (runsJest(words)) {
      runs.jest.push({ directory: current, command: simple });
    }
  }

  return runs;
}

// The scripts of the package.json in `directory`, or null if it has none.
function readScripts(directory) {
  const file = path.join(REPO_ROOT, directory, "package.json");
  if (!fs.existsSync(file)) {
    return null;
  }
  return JSON.parse(fs.readFileSync(file, "utf8")).scripts || {};
}

/*
 * Every script and jest command line an npm script run reaches: the script,
 * its pre- and post- scripts, and what each of them runs in turn.
 */
function reachedFrom(run, scriptsOf, seen = new Set()) {
  const key = `${run.directory} ${run.script}`;
  if (seen.has(key)) {
    return [];
  }
  seen.add(key);

  const scripts = scriptsOf(run.directory);
  if (!scripts) {
    return [];
  }

  const reached = [];
  for (const name of [`pre${run.script}`, run.script, `post${run.script}`]) {
    const text = scripts[name];
    if (typeof text !== "string") {
      continue;
    }
    reached.push({ directory: run.directory, script: name, text });
    for (const nested of runsOf(text, run.directory).scripts) {
      reached.push(...reachedFrom(nested, scriptsOf, seen));
    }
  }
  return reached;
}

// The directory a step's shell starts in: its own, else its job's or its workflow's `defaults.run`.
function startDirectoryOf(workflow, job, step) {
  const own = stepWorkingDirectory(step);
  if (own || typeof step.run !== "string") {
    return own;
  }
  const written =
    ((job.defaults || {}).run || {})["working-directory"] ||
    ((workflow.defaults || {}).run || {})["working-directory"] ||
    "";
  const directory = String(written).replace(/\/+$/, "");
  return directory === "." ? "" : directory;
}

/*
 * Every step of every workflow: where it is, the workflow's triggers, and
 * what the step runs (runsOf).
 */
function ciSteps() {
  const found = [];

  for (const file of fs.readdirSync(WORKFLOWS_DIR).sort()) {
    if (!/\.ya?ml$/.test(file)) {
      continue;
    }
    const workflow =
      yaml.load(fs.readFileSync(path.join(WORKFLOWS_DIR, file), "utf8")) || {};
    for (const [jobName, job] of Object.entries(workflow.jobs || {})) {
      for (const [index, step] of (job.steps || []).entries()) {
        found.push({
          where: `${file} > ${jobName} > ${step.name || `step ${index + 1}`}`,
          triggers: workflow.on || {},
          runs: runsOf(
            stepCommand(step),
            startDirectoryOf(workflow, job, step),
          ),
        });
      }
    }
  }

  return found;
}

module.exports = { ciSteps, reachedFrom, readScripts, runsOf };
