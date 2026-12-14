"use strict";

/**
 * Which Dockerfile.tpl files are the repository's (Utils/DockerfileTemplate's
 * findTemplates), the list ContainerImageHardening, EnterpriseEditionBuild,
 * EnterpriseSbomCoverage and the agents' release suites hold every image to.
 *
 * They were every Dockerfile.tpl in the working tree, so a checkout with an
 * agent's mirrored copies under .claude/ - ignored by git, never checked out
 * by CI - had more templates than CI, and "detection finds exactly the Node
 * images the repository builds" failed there (#11277). In a git checkout
 * they are now the ones git has, tracked or new and not ignored; outside
 * one, every one under the folder, as configure.sh's `find` lists them.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const {
  findTemplates,
  walkTemplates,
  gitEnvironment,
} = require("./Utils/DockerfileTemplate");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

const scratchDirs = [];

afterAll(() => {
  for (const dir of scratchDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

function scratch() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "dockerfile-templates-"));
  scratchDirs.push(dir);
  return dir;
}

function write(root, relative, text = "FROM scratch\n") {
  fs.mkdirSync(path.dirname(path.join(root, relative)), { recursive: true });
  fs.writeFileSync(path.join(root, relative), text);
}

// git in `cwd`, as findTemplates runs it: the checkout found from the folder.
function git(cwd, args) {
  const result = spawnSync("git", ["-c", "init.defaultBranch=main", ...args], {
    cwd,
    env: gitEnvironment(),
    encoding: "utf8",
  });

  expect({ args, status: result.status, stderr: result.stderr }).toEqual({
    args,
    status: 0,
    stderr: expect.any(String),
  });

  return result.stdout;
}

/*
 * A checkout of its own: a tracked template, a new one not yet added, a
 * tracked one taken off the disk, an agent's mirrored copy and a package's
 * own under folders git ignores, and files named almost alike.
 */
function checkoutWithCopies() {
  const root = scratch();

  git(root, ["init", "-q"]);
  write(root, ".gitignore", ".claude/\nnode_modules/\n");
  write(root, "packages/App/Dockerfile.tpl");
  write(root, "packages/Gone/Dockerfile.tpl");
  git(root, ["add", ".gitignore", "packages"]);
  fs.rmSync(path.join(root, "packages", "Gone"), { recursive: true });

  write(root, "agents/NewAgent/Dockerfile.tpl");
  write(
    root,
    ".claude/handoff/epic/agent/route-B/mirror/packages/App/Dockerfile.tpl",
  );
  write(root, "packages/App/node_modules/some-package/Dockerfile.tpl");
  write(root, "packages/App/Dockerfile.tpl.bak");
  write(root, "packages/App/NotADockerfile.tpl");

  return root;
}

describe("the Dockerfile.tpl files that are the repository's", () => {
  test("in a git checkout: those git has, tracked or new, never one it ignores, one gone from the disk, or a file named almost alike", () => {
    const root = checkoutWithCopies();

    expect(findTemplates(root)).toEqual([
      "agents/NewAgent/Dockerfile.tpl",
      "packages/App/Dockerfile.tpl",
    ]);
  });

  test("the same from a git hook, whose GIT_DIR and GIT_INDEX_FILE name another checkout", () => {
    const root = checkoutWithCopies();
    const kept = {
      GIT_DIR: process.env.GIT_DIR,
      GIT_INDEX_FILE: process.env.GIT_INDEX_FILE,
    };

    process.env.GIT_DIR = path.join(REPO_ROOT, ".git");
    process.env.GIT_INDEX_FILE = path.join(REPO_ROOT, ".git", "index");

    try {
      expect(findTemplates(root)).toEqual([
        "agents/NewAgent/Dockerfile.tpl",
        "packages/App/Dockerfile.tpl",
      ]);
    } finally {
      for (const [name, value] of Object.entries(kept)) {
        if (value === undefined) {
          delete process.env[name];
        } else {
          process.env[name] = value;
        }
      }
    }
  });

  test("outside a git checkout: every one under the folder, as configure.sh's find lists them, but node_modules' and .git's", () => {
    const root = scratch();

    write(root, "packages/App/Dockerfile.tpl");
    write(root, ".claude/handoff/mirror/packages/App/Dockerfile.tpl");
    write(root, "packages/App/node_modules/some-package/Dockerfile.tpl");
    write(root, ".git/Dockerfile.tpl");

    // Not in a checkout of any kind.
    expect(
      spawnSync("git", ["rev-parse", "--is-inside-work-tree"], {
        cwd: root,
        env: gitEnvironment(),
        encoding: "utf8",
      }).status,
    ).not.toBe(0);

    expect(findTemplates(root)).toEqual([
      ".claude/handoff/mirror/packages/App/Dockerfile.tpl",
      "packages/App/Dockerfile.tpl",
    ]);
    expect(findTemplates(root)).toEqual(walkTemplates(root));
  });

  test("this checkout's: every one in its working tree but those git ignores, none under .claude", () => {
    const found = findTemplates(REPO_ROOT);
    const walked = walkTemplates(REPO_ROOT);
    const ignored = spawnSync("git", ["check-ignore", "--stdin"], {
      cwd: REPO_ROOT,
      env: gitEnvironment(),
      input: walked.join("\n"),
      encoding: "utf8",
    })
      .stdout.split("\n")
      .filter(Boolean);

    expect(found).toEqual(
      walked.filter((template) => {
        return !ignored.includes(template);
      }),
    );
    expect(found).toEqual(
      expect.arrayContaining(["packages/Home/Dockerfile.tpl"]),
    );
    expect(
      found.filter((template) => {
        return template.startsWith(".claude/");
      }),
    ).toEqual([]);
  });
});
