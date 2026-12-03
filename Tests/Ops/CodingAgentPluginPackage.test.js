"use strict";

/**
 * Scripts/MCP/BuildCodingAgentPlugin.js (`npm run build-coding-agent-plugin`)
 * builds the folder OneUptime publishes as its plugin for coding agents, from
 * packages/App/FeatureSet/MCP/CodingAgentPlugin and the ChatGPT package's
 * listing. A maintainer builds it into a clone of the plugin's repository and
 * pushes, so this holds what the build does to a folder: every file the
 * package publishes in its place, byte for byte; nothing left from an earlier
 * build, while the clone's .git stays; and no folder emptied that the build
 * did not write. What the plugin says is held by
 * packages/App/FeatureSet/MCP/Tests/CodingAgentPlugin.test.ts.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = "Scripts/MCP/BuildCodingAgentPlugin.js";
const PACKAGE_DIRECTORY = "packages/App/FeatureSet/MCP/CodingAgentPlugin";
const CHATGPT_DIRECTORY = "packages/App/FeatureSet/MCP/ChatGPTPlugin";
const BRAND_ICON =
  "packages/Common/Server/Static/Brand/favicons/oneuptime-up-v1.svg";

// The files of the other clients, which Antigravity's validator warns it skips.
const OTHER_CLIENTS_FILES = [".mcp.json", "mcp.json", "plugin.json"];

function filesUnder(directory) {
  return fs.readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(directory, entry.name);
    return entry.isDirectory() ? filesUnder(full) : [full];
  });
}

function relativeFiles(directory) {
  return filesUnder(directory)
    .map((file) => {
      return path.relative(directory, file).split(path.sep).join("/");
    })
    .sort();
}

// The skills, as the package holds them.
function skillFiles() {
  return relativeFiles(path.join(REPO_ROOT, PACKAGE_DIRECTORY, "skills")).map(
    (file) => {
      return `skills/${file}`;
    },
  );
}

function build(args, options = {}) {
  const env = { ...process.env, ...options.env };

  if (!options.env || !("INIT_CWD" in options.env)) {
    // As when it is run with node directly, not through npm.
    delete env.INIT_CWD;
  }

  return spawnSync(process.execPath, [path.join(REPO_ROOT, SCRIPT), ...args], {
    cwd: options.cwd || REPO_ROOT,
    env,
    encoding: "utf8",
    timeout: 60000,
  });
}

let workDir = "";

beforeAll(() => {
  workDir = fs.mkdtempSync(path.join(os.tmpdir(), "coding-agent-plugin-"));
});

afterAll(() => {
  if (workDir) {
    fs.rmSync(workDir, { recursive: true, force: true });
  }
});

test("npm run build-coding-agent-plugin runs it", () => {
  const scripts = JSON.parse(
    fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
  ).scripts;

  expect(scripts["build-coding-agent-plugin"]).toBe(`node ./${SCRIPT}`);
});

test("writes the manifests, the README, the licence, the icons and every skill, and nothing else", () => {
  const output = path.join(workDir, "all");
  const result = build([output]);

  expect(result.status).toBe(0);
  expect(skillFiles().length).toBeGreaterThanOrEqual(3);
  expect(relativeFiles(output)).toEqual(
    [
      ".antigravity-plugin/plugin.json",
      ".claude-plugin/plugin.json",
      ".cursor-plugin/plugin.json",
      ".mcp.json",
      "LICENSE",
      "NOTICE",
      "README.md",
      "assets/antigravity-logo.svg",
      "assets/logo.png",
      "mcp.json",
      "mcp_config.json",
      "plugin.json",
      ...skillFiles(),
    ].sort(),
  );
});

test("gives Antigravity OneUptime's own icon, its view widened by an eighth of its side each way", () => {
  const output = path.join(workDir, "antigravity-logo");
  expect(build([output]).status).toBe(0);

  const logo = fs.readFileSync(
    path.join(output, "assets/antigravity-logo.svg"),
    "utf8",
  );
  const icon = fs.readFileSync(path.join(REPO_ROOT, BRAND_ICON), "utf8");
  const iconRoot =
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 375 375">';
  const logoRoot =
    '<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="-46.875 -46.875 468.75 468.75">';

  // 46.875 of 468.75 is a tenth: the icon's square fills the middle 0.8.
  expect(icon.startsWith(iconRoot)).toBe(true);
  expect(logo).toBe(logoRoot + icon.slice(iconRoot.length));

  const manifest = JSON.parse(
    fs.readFileSync(
      path.join(output, ".antigravity-plugin/plugin.json"),
      "utf8",
    ),
  );
  expect(manifest.logo).toBe("assets/antigravity-logo.svg");
});

test("copies the skills, the licence and the ChatGPT listing's icon byte for byte", () => {
  const output = path.join(workDir, "bytes");
  expect(build([output]).status).toBe(0);

  const copies = [
    ...skillFiles().map((file) => {
      return [file, path.join(PACKAGE_DIRECTORY, file)];
    }),
    ["LICENSE", "LICENSE"],
    ["NOTICE", "NOTICE"],
    ["assets/logo.png", path.join(CHATGPT_DIRECTORY, "assets/logo.png")],
  ];

  for (const [built, source] of copies) {
    expect([
      built,
      Buffer.compare(
        fs.readFileSync(path.join(output, built)),
        fs.readFileSync(path.join(REPO_ROOT, source)),
      ),
    ]).toEqual([built, 0]);
  }
});

// The version each of the four manifests carries.
function versionsIn(output) {
  return [
    "plugin.json",
    ".claude-plugin/plugin.json",
    ".cursor-plugin/plugin.json",
    ".antigravity-plugin/plugin.json",
  ].map((file) => {
    return JSON.parse(fs.readFileSync(path.join(output, file), "utf8")).version;
  });
}

test("stamps every manifest with the repository's VERSION, or with the version --version names", () => {
  const release = fs
    .readFileSync(path.join(REPO_ROOT, "VERSION"), "utf8")
    .trim();
  const byDefault = path.join(workDir, "default-version");
  expect(build([byDefault]).status).toBe(0);
  expect(versionsIn(byDefault)).toEqual([release, release, release, release]);

  const named = path.join(workDir, "named-version");
  expect(build(["--version", "9.8.7", named]).status).toBe(0);
  expect(versionsIn(named)).toEqual(["9.8.7", "9.8.7", "9.8.7", "9.8.7"]);
});

/*
 * The Antigravity CLI checks a plugin the way Antigravity loads it. CI has no
 * Antigravity, so this runs where a maintainer has one, as the release test
 * runs shellcheck. In a folder that serves other clients too, the validator
 * warns that it skips their files: mcp.json, .mcp.json, and the root
 * plugin.json that .antigravity-plugin/plugin.json shadows. Antigravity's docs
 * call those warnings expected, and its Marketplace does not block on them.
 * Anything else, an error or a warning on Antigravity's own files, fails.
 */
test("passes Antigravity's validator when it is installed, but for the other clients' files", () => {
  const output = path.join(workDir, "antigravity-validate");
  expect(build([output]).status).toBe(0);

  const result = spawnSync("agy", ["plugin", "validate", "--json", output], {
    encoding: "utf8",
    timeout: 120000,
  });

  if (result.error) {
    return;
  }

  const report = JSON.parse(result.stdout);

  expect(report.manifest).toBe(".antigravity-plugin/plugin.json");
  expect(report.name).toBe("oneuptime");
  expect(report.components).toMatchObject({
    skills: fs.readdirSync(path.join(REPO_ROOT, PACKAGE_DIRECTORY, "skills"))
      .length,
    mcpServers: 1,
  });
  expect(
    report.findings.filter((finding) => {
      return (
        finding.severity === "error" ||
        (finding.severity === "warning" &&
          !OTHER_CLIENTS_FILES.includes(finding.file))
      );
    }),
  ).toEqual([]);
  expect(result.status).toBe(0);
});

test("refuses a version that is not major.minor.patch, and an option it does not know, and writes nothing", () => {
  const output = path.join(workDir, "refused");

  const badVersion = build(["--version", "next", output]);
  expect(badVersion.status).toBe(1);
  expect(badVersion.stderr).toContain('not "next"');

  const unknown = build(["--force", output]);
  expect(unknown.status).toBe(1);
  expect(unknown.stderr).toContain("Unknown option --force");

  expect(fs.existsSync(output)).toBe(false);
});

test("replaces an earlier build, and keeps the .git of a clone", () => {
  const output = path.join(workDir, "clone");
  expect(build([output]).status).toBe(0);

  fs.writeFileSync(path.join(output, "stray.txt"), "left over");
  fs.mkdirSync(path.join(output, ".git"));
  fs.writeFileSync(path.join(output, ".git", "HEAD"), "ref: refs/heads/main\n");

  expect(build([output]).status).toBe(0);
  expect(fs.existsSync(path.join(output, "stray.txt"))).toBe(false);
  expect(fs.readFileSync(path.join(output, ".git", "HEAD"), "utf8")).toBe(
    "ref: refs/heads/main\n",
  );
});

test("refuses a folder that holds something else, and leaves it as it was", () => {
  const output = path.join(workDir, "someone-elses");
  fs.mkdirSync(output);
  fs.writeFileSync(path.join(output, "notes.txt"), "keep me");

  const result = build([output]);

  expect(result.status).toBe(1);
  expect(result.stderr).toContain("is not an earlier build of this plugin");
  expect(fs.readdirSync(output)).toEqual(["notes.txt"]);
});

test("writes a relative output path where it is run from, and npm's INIT_CWD wins", () => {
  const here = path.join(workDir, "here");
  fs.mkdirSync(here);

  expect(build(["out/oneuptime"], { cwd: here }).status).toBe(0);
  expect(
    fs.existsSync(path.join(here, "out", "oneuptime", ".claude-plugin")),
  ).toBe(true);

  // npm runs the script from the repository root and keeps the caller's place in INIT_CWD.
  const caller = path.join(workDir, "caller");
  fs.mkdirSync(caller);

  expect(
    build(["via-npm"], { cwd: REPO_ROOT, env: { INIT_CWD: caller } }).status,
  ).toBe(0);
  expect(fs.existsSync(path.join(caller, "via-npm", "plugin.json"))).toBe(true);
  expect(fs.existsSync(path.join(REPO_ROOT, "via-npm"))).toBe(false);
});
