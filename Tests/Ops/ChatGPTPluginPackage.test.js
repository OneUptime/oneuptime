"use strict";

/**
 * Scripts/MCP/BuildChatGPTPlugin.sh (`npm run build-chatgpt-plugin`) builds
 * the ZIP OneUptime uploads to the ChatGPT plugin directory, from the package
 * in Scripts/MCP/ChatGPTPlugin. The portal reads plugin.json, mcp.json,
 * skills/ and the files they name from the root of the archive, so this holds
 * what the ZIP contains: every file of the package but its README, at the
 * root, and the coding agent plugin's skills under skills/, byte for byte, and
 * nothing left from an earlier build.
 *
 * It also holds what the listing promises to what a person gets. ChatGPT calls
 * only the tools it is shown, and at the plugin's address the server shows its
 * core toolset, so each promise names the tools that keep it, and each of them
 * is in that toolset. The coding agents' listing takes its words from this one.
 *
 * It needs zip and unzip, which the Ops workflow's runner has. Without them
 * the ZIP checks are skipped with the reason logged, except when CI is set:
 * then they fail, because a check of a ZIP must not pass by skipping.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = "Scripts/MCP/BuildChatGPTPlugin.sh";
const PACKAGE_DIRECTORY = "Scripts/MCP/ChatGPTPlugin";
const SKILLS_DIRECTORY = "Scripts/MCP/CodingAgentPlugin/skills";
const TOOLSETS = "rust/crates/ou-mcp/src/toolsets.rs";

// Each line under "What you can do", and the tools that keep it.
const PROMISES = {
  "See open incidents and alerts with their severity, state and timeline, and acknowledge or resolve them.":
    [
      "list_incidents",
      "get_incident",
      "list_alerts",
      // Reads a timeline, with the tool of any other read-only list.
      "oneuptime_call_read_tool",
      "acknowledge_incident",
      "resolve_incident",
      "acknowledge_alert",
      "resolve_alert",
    ],
  "Add internal notes to incidents and alerts, or post a public note to your status page.":
    ["add_incident_note", "add_alert_note"],
  "Find monitors that are down or degraded, create monitors, set up who is paged, and invite people to the project.":
    [
      "list_monitors",
      "list_monitor_statuses",
      "create_monitor",
      "set_up_website_monitoring",
      "set_up_service_monitor",
      "set_up_paging",
      "add_to_on_call_policy",
      "invite_people",
    ],
  "Publish a status page, put monitors on it, and read its announcements and scheduled maintenance.":
    [
      "publish_status_page",
      "add_monitors_to_status_page",
      "get_public_status_page_announcements",
      "get_public_status_page_scheduled_maintenance",
    ],
  "Query logs, metrics, traces, exceptions and other telemetry, read-only.": [
    "list_logs",
    "list_metrics",
    "list_spans",
    "get_trace",
    "list_exception_instances",
    "oneuptime_call_read_tool",
  ],
  "Read public OneUptime status pages.": [
    "get_public_status_page_overview",
    "get_public_status_page_incidents",
  ],
};

function hasCommand(command) {
  return spawnSync("sh", ["-c", `command -v ${command}`]).status === 0;
}

const HAS_ZIP = hasCommand("zip") && hasCommand("unzip");
const IN_CI = Boolean(process.env["CI"]);

if (!HAS_ZIP && !IN_CI) {
  console.log(
    "ChatGPT plugin ZIP checks skipped: zip or unzip is not on PATH (the Ops workflow's runner has both).",
  );
}

function filesUnder(directory) {
  return fs.readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(directory, entry.name);
    return entry.isDirectory() ? filesUnder(full) : [full];
  });
}

// Every file under a directory of the repository, as a path from it.
function relativeFiles(directory) {
  const root = path.join(REPO_ROOT, directory);

  return filesUnder(root).map((file) => {
    return path.relative(root, file).split(path.sep).join("/");
  });
}

/*
 * What the ZIP holds, each entry with the file it is copied from: every file
 * of the package but its README, and the coding agent plugin's skills.
 */
function zipSources() {
  const sources = new Map();

  for (const file of relativeFiles(PACKAGE_DIRECTORY)) {
    if (file !== "README.md") {
      sources.set(file, path.join(PACKAGE_DIRECTORY, file));
    }
  }

  for (const file of relativeFiles(SKILLS_DIRECTORY)) {
    if (path.basename(file) !== ".DS_Store") {
      sources.set(`skills/${file}`, path.join(SKILLS_DIRECTORY, file));
    }
  }

  return sources;
}

function packageFiles() {
  return [...zipSources().keys()].sort();
}

function entriesOf(zipFile) {
  const result = spawnSync("unzip", ["-Z1", zipFile], { encoding: "utf8" });
  expect(result.status).toBe(0);
  return result.stdout
    .split("\n")
    .filter((line) => {
      return line.length > 0;
    })
    .sort();
}

// The tools the server shows where the address names no toolset.
function coreTools() {
  const source = fs.readFileSync(path.join(REPO_ROOT, TOOLSETS), "utf8");
  const list = source.match(
    /pub const CORE_TOOL_NAMES: &\[&str\] = &\[([\s\S]*?)\n\];/,
  )[1];

  return [...list.matchAll(/^\s*"([a-z_]+)",$/gm)].map(([, name]) => {
    return name;
  });
}

function readPackage(file) {
  return JSON.parse(
    fs.readFileSync(path.join(REPO_ROOT, PACKAGE_DIRECTORY, file), "utf8"),
  );
}

describe("what the listing says", () => {
  const manifest = readPackage("plugin.json");
  const {
    interface: listing,
    review,
    publication,
  } = manifest.extensions["com.openai"];
  const core = coreTools();

  test("the plugin's address shows the core toolset, which this file can read", () => {
    const servers = Object.values(readPackage("mcp.json").mcpServers);

    // With ?toolsets= the server would show other tools.
    expect(
      servers.map(({ url }) => {
        return url;
      }),
    ).toEqual(["https://oneuptime.com/mcp"]);
    expect(core.length).toBeGreaterThan(40);
    expect(new Set(core).size).toBe(core.length);
  });

  test("every line under What you can do stands above with the tools that keep it", () => {
    const lines = listing.longDescription
      .split("What you can do:\n")[1]
      .split("\n\n")[0]
      .split("\n");

    expect(lines).toEqual(
      Object.keys(PROMISES).map((promise) => {
        return `- ${promise}`;
      }),
    );
  });

  test.each(Object.entries(PROMISES))("%s", (_promise, tools) => {
    expect(
      tools.filter((tool) => {
        return !core.includes(tool);
      }),
    ).toEqual([]);
  });

  test("the review's test cases call only tools the server shows", () => {
    const { positive } = review.test_cases;

    expect(positive).toHaveLength(5);
    for (const { prompt, tools_triggered: tools } of positive) {
      expect([
        prompt,
        tools.split(", ").filter((tool) => {
          return !core.includes(tool);
        }),
      ]).toEqual([prompt, []]);
    }
  });

  test("the release notes give the number of skills the ZIP carries", () => {
    const skills = fs.readdirSync(path.join(REPO_ROOT, SKILLS_DIRECTORY));

    expect(skills).toHaveLength(8);
    expect(publication.release_notes).toContain("with eight skills:");
  });

  test.each([
    ["displayName", 30],
    ["shortDescription", 30],
    ["longDescription", 4000],
    ["developerName", 80],
  ])("%s has at most the %i characters OpenAI takes", (field, limit) => {
    expect(listing[field].length).toBeGreaterThan(0);
    expect(listing[field].length).toBeLessThanOrEqual(limit);
  });

  // OpenAI's guidelines forbid them there, and its scan flags them.
  test("it names no price, plan, subscription, trial, discount or promotion", () => {
    const words = [
      manifest.description,
      listing.shortDescription,
      listing.longDescription,
      ...listing.capabilities,
      ...listing.defaultPrompt,
      publication.release_notes,
    ].join("\n");

    expect(
      words.match(
        /\b(?:pric(?:es?|ed|ing)|plans?|subscri\w*|trials?|discount\w*|promo\w*|billing|upgrade\w*|free)\b|\$\s?\d/gi,
      ),
    ).toBeNull();
  });
});

test("npm run build-chatgpt-plugin runs it", () => {
  const scripts = JSON.parse(
    fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
  ).scripts;

  expect(scripts["build-chatgpt-plugin"]).toBe(`bash ./${SCRIPT}`);
});

(HAS_ZIP || IN_CI ? describe : describe.skip)(`${SCRIPT}`, () => {
  let workDir = "";

  beforeAll(() => {
    if (!HAS_ZIP) {
      throw new Error(
        "CI is set but zip or unzip is not on PATH; these checks must not pass by skipping.",
      );
    }
    workDir = fs.mkdtempSync(path.join(os.tmpdir(), "chatgpt-plugin-"));
  });

  afterAll(() => {
    if (workDir) {
      fs.rmSync(workDir, { recursive: true, force: true });
    }
  });

  function build(args, cwd = REPO_ROOT) {
    const env = { ...process.env };
    // As when it is run with bash directly, not through npm.
    delete env.INIT_CWD;
    return spawnSync("bash", [path.join(REPO_ROOT, SCRIPT), ...args], {
      cwd,
      env,
      encoding: "utf8",
      timeout: 60000,
    });
  }

  test("puts every file of the package but its README at the root of the ZIP, and the coding agent plugin's skills under skills/ (the checks below are not vacuous)", () => {
    const zipFile = path.join(workDir, "plugin.zip");
    const result = build([zipFile]);

    expect(result.status).toBe(0);
    expect(packageFiles()).toEqual(
      expect.arrayContaining([
        "plugin.json",
        "mcp.json",
        "skills/investigate-incident/SKILL.md",
      ]),
    );
    expect(entriesOf(zipFile)).toEqual(packageFiles());
  });

  test("copies each file byte for byte", () => {
    const zipFile = path.join(workDir, "bytes.zip");
    expect(build([zipFile]).status).toBe(0);

    for (const [file, sourceFile] of zipSources()) {
      const unzipped = spawnSync("unzip", ["-p", zipFile, file]);
      const source = fs.readFileSync(path.join(REPO_ROOT, sourceFile));

      expect([file, Buffer.compare(unzipped.stdout, source)]).toEqual([
        file,
        0,
      ]);
    }
  });

  test("replaces an earlier ZIP rather than adding to it", () => {
    const zipFile = path.join(workDir, "rebuilt.zip");
    const stray = path.join(workDir, "stray.txt");
    fs.writeFileSync(stray, "left over");
    expect(
      spawnSync("zip", ["-q", "-j", zipFile, stray], { cwd: workDir }).status,
    ).toBe(0);

    expect(build([zipFile]).status).toBe(0);
    expect(entriesOf(zipFile)).toEqual(packageFiles());
  });

  test("writes a relative output path where it is run from, and npm's INIT_CWD wins", () => {
    const here = path.join(workDir, "here");
    fs.mkdirSync(here);

    expect(build(["out/plugin.zip"], here).status).toBe(0);
    expect(fs.existsSync(path.join(here, "out", "plugin.zip"))).toBe(true);

    // npm runs the script from the repository root and keeps the caller's place in INIT_CWD.
    const caller = path.join(workDir, "caller");
    fs.mkdirSync(caller);
    const throughNpm = spawnSync(
      "bash",
      [path.join(REPO_ROOT, SCRIPT), "via-npm.zip"],
      {
        cwd: REPO_ROOT,
        env: { ...process.env, INIT_CWD: caller },
        encoding: "utf8",
        timeout: 60000,
      },
    );

    expect(throughNpm.status).toBe(0);
    expect(fs.existsSync(path.join(caller, "via-npm.zip"))).toBe(true);
    expect(fs.existsSync(path.join(REPO_ROOT, "via-npm.zip"))).toBe(false);
  });
});
