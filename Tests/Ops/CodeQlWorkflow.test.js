"use strict";

/**
 * .github/workflows/codeql.yml is CodeQL's advanced setup, written to replace
 * the default setup configured in the repository's settings (see its header
 * for why, and for the two settings that switch it on).
 *
 * It is a like-for-like replacement except for when it runs, for splitting
 * JavaScript/TypeScript across parallel path shards (#13000), and for Rust,
 * which it adds and splits too (#22122): the same languages, build modes and
 * default query suite as default setup, with unsharded languages keeping
 * default setup's categories and shards using distinct
 * /language:<lang>/shard:<shard> categories; never on a push to main, which is
 * the scan it exists to drop; and never cancelled by
 * Scripts/Release/PrioritizeReleaseRuns.sh on its nightly run.
 * It must also stay inert until default setup is off, because GitHub refuses
 * an advanced setup's results while default setup is on - after the analysis
 * has run.
 *
 * Default setup also starts scanning a language when the repository gains
 * one, as it did python on 4 October 2026; this setup scans only the
 * languages its matrix lists. So the suite reads git's index for code in
 * every language CodeQL analyses: each is scanned, or left out with the
 * reason (LEFT_OUT_LANGUAGES), and each scanned language has code for its
 * analysis to read - an analysis that finds none fails.
 *
 * It reads one thing default setup cannot: .github/codeql/codeql-config.yml,
 * whose paths-ignore leaves out the third-party files vendored for offline
 * installs. That list must only ever name directories of third-party files,
 * documented as such, or it would hide OneUptime's own code from code
 * scanning: each directory it names needs a README that says so and lists
 * every file in it with its source. Each JavaScript/TypeScript shard config
 * in .github/codeql/ adds only path partitioning (paths / paths-ignore) on
 * top of that vendored exclusion, and the suite proves the shards form a
 * disjoint, gap-free, balanced partition of the repository's JS/TS code.
 *
 * Rust is split by crate, for its extractor's memory. The suite reads the
 * crates from git's index and from both workspaces' manifests: each belongs to
 * exactly one part, and the one that names no crate takes those added later.
 * The crates without which a part would find nothing, and stay green, are read
 * by every part (SHARED_RUST_CRATES). All that is left out is test code, and no
 * part holds more lines than a runner has the memory for.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { readBashArray } = require("./Utils/ReleaseWorkflow");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const WORKFLOW = ".github/workflows/codeql.yml";
const CONFIG_DIR = ".github/codeql";
const CONFIG_FILE = ".github/codeql/codeql-config.yml";
const PRIORITIZE = "Scripts/Release/PrioritizeReleaseRuns.sh";
// The guard that reads product code the way code scanning does.
const PRODUCT_CODE_GUARD = "packages/Common/Tests/Helpers/CodeScanning.ts";
// Where code scanning's open alerts in vendored code were (#1722, #1750-#1753).
const VENDORED_TAILWIND =
  "packages/Common/Static/Vendor/tailwind/tailwind-3.4.5.js";
// Upper bound on any single JS/TS shard's share of files or lines of code.
const MAX_SHARD_SHARE = 0.35;
const SHARD_CONFIG_ALLOWED_KEYS = new Set(["paths", "paths-ignore"]);
/*
 * The crates every part of the Rust analysis reads, each with what CodeQL
 * would not see without it. A part without one of them does not fail: it finds
 * less, and stays green.
 */
const SHARED_RUST_CRATES = {
  "rust/crates/ou-auth":
    "sign-in and sessions, with their queries, keys and password hashes",
  "rust/crates/ou-base-api":
    "the routes every record has, where a request's fields and filters come in",
  "rust/crates/ou-config":
    "JSON and JavaScript's conversions, which values pass through, and settings with a fixed value that others use as a key",
  "rust/crates/ou-crypto":
    "hashing and encryption, where the passwords and keys of the others end up",
  "rust/crates/ou-db-ch": "the requests that carry a query to ClickHouse",
  "rust/crates/ou-db-pg":
    "the queries that are made of a request's filters and a record's fields",
  "rust/crates/ou-http-kit":
    "the requests that are sent to an address another crate gives it",
  "rust/crates/ou-jobs": "the queries that queue a job with its values",
  "rust/crates/ou-markdown":
    "what becomes of a text on its way into a mail, a message or a page",
  "rust/crates/ou-model-hooks":
    "what else is read and written when a record changes",
  "rust/crates/ou-runtime":
    "what is printed: a password that gets into the log does so here",
  "rust/crates/ou-security":
    "the reading of a request: its body, its query and who sent it",
  "rust/crates/ou-serde-json":
    "what becomes of a text that is read as JSON: the code calls serde_json through this crate",
  "rust/crates/ou-sqlx":
    "any query at all: the code calls its PostgreSQL driver through this crate",
  "rust/crates/ou-wire": "the values of a request after its JSON is read",
};
/*
 * How many lines of Rust one part may hold. CodeQL's extractor takes 6 GB for
 * the workspace and about 1.6 GB more for each million lines (#22122), so at
 * this limit it needs 10 GB of a runner's 16. A part over it gives crates to
 * another part, or to a new one.
 */
const MAX_RUST_PART_LINES = 2_500_000;
// The folders whose Cargo.toml is a workspace's, which lists its crates.
const RUST_WORKSPACES = ["rust", "ee/Rust"];
// Where each crate and program keeps its integration tests.
const RUST_TEST_FOLDERS = [
  "rust/crates/*/tests",
  "rust/bins/*/tests",
  "ee/Rust/*/tests",
];

const workflow = yaml.load(
  fs.readFileSync(path.join(REPO_ROOT, WORKFLOW), "utf8"),
);
// js-yaml reads `on` as a string key.
const triggers = workflow.on;
const analyze = workflow.jobs.analyze;
const matrixEntries = analyze.strategy.matrix.include;
const jsShardEntries = matrixEntries.filter((entry) => {
  return entry.language === "javascript-typescript";
});
const rustPartEntries = matrixEntries.filter((entry) => {
  return entry.language === "rust";
});
const config = yaml.load(
  fs.readFileSync(path.join(REPO_ROOT, CONFIG_FILE), "utf8"),
);
const ignoredPaths = config["paths-ignore"];

// A character a paths-ignore entry reads as a pattern, not as a path.
const PATTERN_CHARACTER = /[*?[\]!+\\]/;
const SECTION_HEADING = /^## /m;
const BACKTICKED_PATH = /^`([^`]+)`$/;
const THIRD_PARTY = /third-party/i;
const VENDORED = /vendored/i;

/*
 * The languages default setup scans, each with the build mode of its
 * analyses on main. `gh api repos/OneUptime/oneuptime/code-scanning/default-setup`
 * listed actions, go, javascript-typescript (with its aliases javascript and
 * typescript) and python on 12 October 2026. Python has no build mode but
 * none.
 */
const DEFAULT_SETUP_MATRIX = [
  { language: "actions", "build-mode": "none" },
  { language: "go", "build-mode": "autobuild" },
  { language: "javascript-typescript", "build-mode": "none" },
  { language: "python", "build-mode": "none" },
];

// Additional languages scanned by advanced setup beyond default setup's baseline.
const ADDITIONAL_SETUP_MATRIX = [{ language: "rust", "build-mode": "none" }];

/*
 * Languages the repository holds code in that neither setup scans, each with
 * the reason. Default setup tries a language when its code arrives, and
 * drops it again when that first analysis fails.
 */
const LEFT_OUT_LANGUAGES = {
  "c-cpp":
    "The Probe's two native helpers for synthetic monitors, and what rust/crates/ou-js-engine adds to QuickJS. Default setup's C/C++ analysis failed on 15 September 2026.",
  csharp:
    "Only the example app in Examples/, which GitHub's language detection counts as documentation, so default setup never tried C#.",
  "java-kotlin":
    "The Android modules of the React Native session replay SDK and of the mobile app (its window posture module). Default setup's Java/Kotlin analysis failed on 14 September 2026.",
  swift:
    "The iOS modules of the same SDK and of the mobile app (its window posture module). Default setup's Swift analysis failed on 14 September 2026.",
};

/*
 * The extensions of the files CodeQL reads as each language it analyses, from
 * the "Supported languages and frameworks" page of its documentation (.cjs
 * from the JavaScript extractor): add a language or an extension here when
 * CodeQL does. The project, manifest and markup files it also recognizes
 * (.csproj, .xaml, Cargo.toml, HTML, JSON, YAML) are no language's code of
 * their own, and Objective-C is not a language CodeQL analyses. GitHub
 * Actions is read from where workflows and actions live.
 *
 * The guard looks for these files rather than for what GitHub's language
 * detection finds: default setup keeps a language only when its analysis
 * succeeds, and an analysis needs files CodeQL reads, so every language a
 * switch could lose has some. It can find more than default setup scans -
 * C# in Examples/, which the detection counts as documentation - and
 * LEFT_OUT_LANGUAGES says why each of those is left out.
 */
const SOURCE_EXTENSIONS = {
  "c-cpp": [
    ".c",
    ".cc",
    ".cpp",
    ".cxx",
    ".c++",
    ".h",
    ".hh",
    ".hpp",
    ".hxx",
    ".h++",
  ],
  csharp: [".cs", ".cshtml"],
  go: [".go"],
  "java-kotlin": [".java", ".kt"],
  "javascript-typescript": [
    ".js",
    ".jsx",
    ".mjs",
    ".cjs",
    ".es",
    ".es6",
    ".vue",
    ".ts",
    ".tsx",
    ".mts",
    ".cts",
  ],
  python: [".py"],
  ruby: [".rb", ".erb", ".gemspec"],
  rust: [".rs"],
  swift: [".swift"],
};
// The file CodeQL reads as a language by its name alone.
const RUBY_GEMFILE = "Gemfile";
// A workflow: a YAML file directly in .github/workflows.
const WORKFLOW_FILE = /^\.github\/workflows\/[^/]+\.ya?ml$/;
// An action's metadata, wherever the action lives.
const ACTION_METADATA_FILE = /(^|\/)action\.ya?ml$/;
// How many of a language's files a failure names.
const FILES_NAMED = 5;

/*
 * Whether a paths-ignore entry names one path of the repository exactly: no
 * pattern characters, nothing relative, no trailing slash. A pattern could
 * reach code nobody meant to leave out, and the checks below could not tell
 * which directory it names.
 */
function isPlainPath(entry) {
  return (
    typeof entry === "string" &&
    entry !== "" &&
    !PATTERN_CHARACTER.test(entry) &&
    !entry.startsWith("/") &&
    !entry.endsWith("/") &&
    !entry.split("/").includes("..") &&
    path.posix.normalize(entry) === entry
  );
}

/*
 * The rows of a README's "## Contents" table, as { path, source }: the
 * backticked path in the first cell (a folder's ends with "/") and what the
 * second cell says it is. The header and separator rows name no path.
 */
function contentsOf(readme) {
  const section = readme.split(SECTION_HEADING).find((part) => {
    return part.startsWith("Contents\n");
  });
  const rows = [];

  for (const line of (section || "").split("\n")) {
    const cells = line
      .split("|")
      .slice(1, -1)
      .map((cell) => {
        return cell.trim();
      });
    const named = cells.length >= 2 ? BACKTICKED_PATH.exec(cells[0]) : null;

    if (named) {
      rows.push({ path: named[1], source: cells[1] });
    }
  }

  return rows;
}

// Every file under a directory but its README, by its path from there.
function filesUnder(directory, prefix = "") {
  const files = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const relativePath = prefix + entry.name;

    if (entry.isDirectory()) {
      files.push(
        ...filesUnder(path.join(directory, entry.name), `${relativePath}/`),
      );
    } else if (relativePath !== "README.md") {
      files.push(relativePath);
    }
  }

  return files.sort();
}

// Whether a row of a Contents table names a file: itself, or its folder.
function names(row, file) {
  return row.path.endsWith("/") ? file.startsWith(row.path) : row.path === file;
}

/*
 * The files of a directory its README's Contents does not name, with a
 * source, as third-party files: what code scanning would skip unaccounted for.
 */
function undocumentedFiles(directory) {
  const rows = contentsOf(
    fs.readFileSync(path.join(directory, "README.md"), "utf8"),
  ).filter((row) => {
    return row.source !== "";
  });

  return filesUnder(directory).filter((file) => {
    return !rows.some((row) => {
      return names(row, file);
    });
  });
}

// What a README's Contents names that its directory does not hold.
function missingContents(directory) {
  const files = filesUnder(directory);

  return contentsOf(fs.readFileSync(path.join(directory, "README.md"), "utf8"))
    .filter((row) => {
      return !files.some((file) => {
        return names(row, file);
      });
    })
    .map((row) => {
      return row.path;
    });
}

// The distinct languages the matrix scans, in its order.
function scannedLanguages() {
  return [
    ...new Set(
      matrixEntries.map((entry) => {
        return entry.language;
      }),
    ),
  ];
}

// The distinct (language, build-mode) pairs in matrix order.
function matrixLanguageBuildModes() {
  const seen = new Set();
  const pairs = [];

  for (const entry of matrixEntries) {
    const key = `${entry.language}:${entry["build-mode"]}`;

    if (!seen.has(key)) {
      seen.add(key);
      pairs.push({
        language: entry.language,
        "build-mode": entry["build-mode"],
      });
    }
  }

  return pairs;
}

// Load a CodeQL configuration YAML file referenced from the workflow.
function loadCodeQlConfig(configFile) {
  return yaml.load(fs.readFileSync(path.join(REPO_ROOT, configFile), "utf8"));
}

// The shards of matrix entries, each with what its config file says.
function withConfigs(entries) {
  return entries.map((entry) => {
    return { ...entry, config: loadCodeQlConfig(entry["config-file"]) };
  });
}

/*
 * Whether an entry of paths or paths-ignore matches a repository-relative file
 * path: it names the file or a folder the file is in. A "*" stands for any one
 * folder, as CodeQL reads it.
 */
function matchesPath(file, entry) {
  if (!entry.includes("*")) {
    return file === entry || file.startsWith(`${entry}/`);
  }

  const folders = file.split("/");

  return entry.split("/").every((name, index) => {
    return name === "*" ? index < folders.length : name === folders[index];
  });
}

/*
 * Whether a CodeQL shard config selects a repository-relative file path:
 * if `paths` is set, the file must match at least one `paths` entry;
 * then any match in `paths-ignore` excludes it.
 */
function matchesShardConfig(file, shardConfig) {
  const included = shardConfig.paths;
  const excluded = shardConfig["paths-ignore"] || [];

  if (
    included &&
    !included.some((entry) => {
      return matchesPath(file, entry);
    })
  ) {
    return false;
  }

  return !excluded.some((entry) => {
    return matchesPath(file, entry);
  });
}

/*
 * Partition `files` across `shards` (each `{ shard, config }`), returning the
 * files matched by each shard plus any gaps (matched by none) and overlaps
 * (matched by more than one).
 */
function partitionFilesByShards(files, shards) {
  const byShard = Object.fromEntries(
    shards.map((shard) => {
      return [shard.shard, []];
    }),
  );
  const gaps = [];
  const overlaps = [];

  for (const file of files) {
    const matched = shards.filter((shard) => {
      return matchesShardConfig(file, shard.config);
    });

    if (matched.length === 0) {
      gaps.push(file);
    } else if (matched.length > 1) {
      overlaps.push([
        file,
        matched.map((shard) => {
          return shard.shard;
        }),
      ]);
    }

    for (const shard of matched) {
      byShard[shard.shard].push(file);
    }
  }

  return { byShard, gaps, overlaps };
}

/*
 * That the entries of a language split into shards each have a name, a config
 * file and a category of their own: results uploaded under a category another
 * shard uses would replace that shard's.
 */
function expectShardsOfTheirOwn(language, entries) {
  for (const key of ["shard", "name", "config-file", "category"]) {
    const values = entries.map((entry) => {
      return entry[key];
    });

    expect([key, new Set(values).size]).toEqual([key, entries.length]);
  }

  for (const entry of entries) {
    expect(typeof entry.shard).toBe("string");
    expect(entry.shard.trim()).not.toBe("");
    expect(entry.name).toBe(`${language} / ${entry.shard}`);
  }
}

// The folder of every crate and program: of each Cargo.toml but a workspace's.
function rustCrates(files) {
  return files
    .filter((file) => {
      return path.posix.basename(file) === "Cargo.toml";
    })
    .map((manifest) => {
      return path.posix.dirname(manifest);
    })
    .filter((folder) => {
      return !RUST_WORKSPACES.includes(folder);
    })
    .sort();
}

// The folders of the crates a workspace's Cargo.toml lists as its members.
function workspaceMembers(workspace) {
  const manifest = fs.readFileSync(
    path.join(REPO_ROOT, workspace, "Cargo.toml"),
    "utf8",
  );
  const [, members] = /^members = \[([^\]]*)\]/m.exec(manifest);

  return [...members.matchAll(/"([^"]+)"/g)].map(([, member]) => {
    return `${workspace}/${member}`;
  });
}

// Whether a file is in a crate's folder of integration tests.
function isRustTest(file) {
  return RUST_TEST_FOLDERS.some((folder) => {
    return matchesPath(file, folder);
  });
}

// Count lines in a file on disk without decoding UTF-8.
function countLines(relativePath) {
  const bytes = fs.readFileSync(path.join(REPO_ROOT, relativePath));
  let lines = 1;

  for (let index = 0; index < bytes.length; index++) {
    if (bytes[index] === 10) {
      lines++;
    }
  }

  return lines;
}

/*
 * The repository's files as git's index lists them: what a checkout, and so
 * code scanning, sees. Without git this fails rather than finding no code.
 */
function trackedFiles() {
  const result = spawnSync("git", ["ls-files", "-z"], {
    cwd: REPO_ROOT,
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
  });

  if (result.status !== 0) {
    throw new Error(`git ls-files failed: ${result.stderr || result.error}`);
  }

  return result.stdout.split("\0").filter(Boolean);
}

// The language CodeQL reads a file as, or null for none.
function codeQlLanguageOf(file) {
  if (WORKFLOW_FILE.test(file) || ACTION_METADATA_FILE.test(file)) {
    return "actions";
  }

  if (path.posix.basename(file) === RUBY_GEMFILE) {
    return "ruby";
  }

  const extension = path.posix.extname(file).toLowerCase();
  const language = Object.keys(SOURCE_EXTENSIONS).find((candidate) => {
    return SOURCE_EXTENSIONS[candidate].includes(extension);
  });

  return language || null;
}

/*
 * Whether code scanning skips a file: paths-ignore names it, or a directory
 * it is in. The same rule as the product code guard's isIgnoredByCodeScanning.
 */
function isSkipped(file, skippedPaths = ignoredPaths) {
  return skippedPaths.some((ignored) => {
    return file === ignored || file.startsWith(`${ignored}/`);
  });
}

/*
 * The languages CodeQL analyses that files hold code in, each with its files,
 * leaving out the files code scanning skips.
 */
function languagesIn(files, skippedPaths = ignoredPaths) {
  const languages = {};

  for (const file of files) {
    const language = isSkipped(file, skippedPaths)
      ? null
      : codeQlLanguageOf(file);

    if (language) {
      if (!languages[language]) {
        languages[language] = [];
      }

      languages[language].push(file);
    }
  }

  return languages;
}

/*
 * The languages files hold code in that the matrix neither scans nor leaves
 * out with a reason - what default setup would start scanning by itself -
 * each with its first files.
 */
function languagesUnaccountedFor(languages, scanned, leftOut) {
  return Object.keys(languages)
    .filter((language) => {
      return !scanned.includes(language) && !Object.hasOwn(leftOut, language);
    })
    .sort()
    .map((language) => {
      return [language, languages[language].slice(0, FILES_NAMED)];
    });
}

describe(WORKFLOW, () => {
  test("scans pull requests, nightly, and on demand - not pushes", () => {
    expect(Object.keys(triggers).sort()).toEqual(
      ["pull_request", "schedule", "workflow_dispatch"].sort(),
    );
    expect(triggers.schedule).toHaveLength(1);
  });

  test("analyses every language default setup did, plus Rust, with the expected build modes", () => {
    // Every language default setup scans, python included, plus rust (build-mode: none).
    expect(matrixLanguageBuildModes()).toEqual([
      ...DEFAULT_SETUP_MATRIX,
      ...ADDITIONAL_SETUP_MATRIX,
    ]);
  });

  test("uploads under distinct categories, keeping default setup's categories for unsharded languages", () => {
    const upload = analyze.steps.find((step) => {
      return /^github\/codeql-action\/analyze@/.test(step.uses || "");
    });

    expect(upload.with.category).toBe("${{ matrix.category }}");

    const categories = matrixEntries.map((entry) => {
      return entry.category;
    });

    // Every parallel matrix job needs its own category so SARIF uploads never overwrite each other.
    expect(new Set(categories).size).toBe(categories.length);

    for (const entry of matrixEntries) {
      if (entry.shard) {
        expect(entry.category).toBe(
          `/language:${entry.language}/shard:${entry.shard}`,
        );
      } else {
        /*
         * Unsharded languages keep default setup's /language:<lang> category
         * so their alerts carry over unchanged.
         */
        expect(entry.category).toBe(`/language:${entry.language}`);
      }
    }
  });

  test("initializes each matrix entry with its language, build mode and existing config file", () => {
    const init = analyze.steps.find((step) => {
      return /^github\/codeql-action\/init@/.test(step.uses || "");
    });

    expect(init.with).toEqual({
      languages: "${{ matrix.language }}",
      "build-mode": "${{ matrix.build-mode }}",
      "config-file": "${{ matrix.config-file }}",
    });

    for (const entry of matrixEntries) {
      expect(typeof entry["config-file"]).toBe("string");
      expect(
        fs.statSync(path.join(REPO_ROOT, entry["config-file"])).isFile(),
      ).toBe(true);

      if (!entry.shard) {
        expect(entry["config-file"]).toBe(`./${CONFIG_FILE}`);
      }
    }
  });

  test("runs nothing until the repository variable says default setup is off", () => {
    expect(analyze.if).toBe("vars.CODEQL_ADVANCED_SETUP == 'true'");
  });

  test("gives every analysis job enough time to finish within GitHub-hosted runner limits", () => {
    // Sharded JS/TS jobs finish well under 4 hours, with headroom up to GitHub's 6-hour max.
    expect(analyze["timeout-minutes"]).toBeGreaterThanOrEqual(240);
    expect(analyze["timeout-minutes"]).toBeLessThanOrEqual(360);
  });

  test("an analysis that fails leaves the others running", () => {
    expect(analyze.strategy["fail-fast"]).toBe(false);
  });

  test("may write security events, and nothing else beyond reading", () => {
    expect(workflow.permissions).toEqual({ contents: "read" });
    expect(analyze.permissions).toEqual({
      actions: "read",
      contents: "read",
      "security-events": "write",
    });
  });

  /*
   * A release is in flight most days, and PrioritizeReleaseRuns.sh cancels
   * every other run while one is: cancelling CodeQL's nightly run every night
   * left main with no completed scan (#13000).
   */
  test("PrioritizeReleaseRuns.sh never cancels its nightly scheduled runs", () => {
    expect(
      readBashArray(
        fs.readFileSync(path.join(REPO_ROOT, PRIORITIZE), "utf8"),
        "KEPT_SCHEDULED_SCANS",
      ),
    ).toContain(workflow.name);
  });
});

describe(`${WORKFLOW}: JavaScript/TypeScript path shards`, () => {
  let allTracked = [];
  let shards = [];

  beforeAll(() => {
    allTracked = trackedFiles();
    shards = withConfigs(jsShardEntries);
  });

  test("splits javascript-typescript into multiple shards with distinct names, config files and categories", () => {
    expect(shards.length).toBeGreaterThanOrEqual(3);
    expectShardsOfTheirOwn("javascript-typescript", shards);
  });

  test("each shard config sets only paths and paths-ignore so the default query suite and overlay analysis stay intact", () => {
    for (const shard of shards) {
      const keys = Object.keys(shard.config);

      expect(keys.length).toBeGreaterThan(0);

      for (const key of keys) {
        expect([shard.shard, key, SHARD_CONFIG_ALLOWED_KEYS.has(key)]).toEqual([
          shard.shard,
          key,
          true,
        ]);
      }
    }
  });

  test("each shard config uses plain repository paths that exist, and ignores every globally ignored vendored directory", () => {
    for (const shard of shards) {
      const included = shard.config.paths || [];
      const excluded = shard.config["paths-ignore"] || [];

      for (const entry of [...included, ...excluded]) {
        expect([shard.shard, entry, isPlainPath(entry)]).toEqual([
          shard.shard,
          entry,
          true,
        ]);
        expect([
          shard.shard,
          entry,
          fs.existsSync(path.join(REPO_ROOT, entry)),
        ]).toEqual([shard.shard, entry, true]);
      }

      for (const ignored of ignoredPaths) {
        expect([shard.shard, excluded.includes(ignored)]).toEqual([
          shard.shard,
          true,
        ]);
      }
    }
  });

  test("has exactly one catch-all shard without paths so new top-level directories and packages are covered automatically", () => {
    const catchAllShards = shards.filter((shard) => {
      return !shard.config.paths;
    });

    expect(
      catchAllShards.map((shard) => {
        return shard.shard;
      }),
    ).toHaveLength(1);
  });

  test("every config file in .github/codeql/ is referenced by the workflow", () => {
    const referenced = new Set(
      matrixEntries.map((entry) => {
        return path.posix.normalize(entry["config-file"]);
      }),
    );
    const onDisk = fs
      .readdirSync(path.join(REPO_ROOT, CONFIG_DIR))
      .filter((name) => {
        return /\.ya?ml$/.test(name);
      })
      .map((name) => {
        return path.posix.join(CONFIG_DIR, name);
      })
      .sort();

    expect(onDisk).toEqual([...referenced].sort());
  });

  test("every non-vendored JS/TS file in the repository is covered by exactly one shard, with zero gaps and zero overlaps", () => {
    const jsFiles = languagesIn(allTracked)["javascript-typescript"] || [];
    const { byShard, gaps, overlaps } = partitionFilesByShards(jsFiles, shards);

    expect(gaps.slice(0, FILES_NAMED)).toEqual([]);
    expect(overlaps.slice(0, FILES_NAMED)).toEqual([]);

    for (const shard of shards) {
      expect([shard.shard, byShard[shard.shard].length > 0]).toEqual([
        shard.shard,
        true,
      ]);
    }
  });

  test("every non-vendored tracked file in the repository (including HTML, EJS, JSON and YAML) is partitioned with zero gaps and zero overlaps", () => {
    const nonVendored = allTracked.filter((file) => {
      return !isSkipped(file);
    });
    const { gaps, overlaps } = partitionFilesByShards(nonVendored, shards);

    expect(gaps.slice(0, FILES_NAMED)).toEqual([]);
    expect(overlaps.slice(0, FILES_NAMED)).toEqual([]);
  });

  test("no JS/TS shard holds more than 35% of JS/TS files or lines of code", () => {
    const jsFiles = languagesIn(allTracked)["javascript-typescript"] || [];
    const { byShard } = partitionFilesByShards(jsFiles, shards);
    const totalFiles = jsFiles.length;
    const linesByShard = {};
    let totalLines = 0;

    for (const shard of shards) {
      let shardLines = 0;

      for (const file of byShard[shard.shard]) {
        shardLines += countLines(file);
      }

      linesByShard[shard.shard] = shardLines;
      totalLines += shardLines;
    }

    for (const shard of shards) {
      const fileShare = byShard[shard.shard].length / totalFiles;
      const lineShare = linesByShard[shard.shard] / totalLines;

      expect({
        shard: shard.shard,
        withinFileLimit: fileShare <= MAX_SHARD_SHARE,
        fileShare: Number(fileShare.toFixed(3)),
      }).toEqual({
        shard: shard.shard,
        withinFileLimit: true,
        fileShare: Number(fileShare.toFixed(3)),
      });
      expect({
        shard: shard.shard,
        withinLineLimit: lineShare <= MAX_SHARD_SHARE,
        lineShare: Number(lineShare.toFixed(3)),
      }).toEqual({
        shard: shard.shard,
        withinLineLimit: true,
        lineShare: Number(lineShare.toFixed(3)),
      });
    }
  });

  test("future packages, root scripts and prefix-similar paths land in the right shard without gaps or overlaps", () => {
    const syntheticFiles = [
      ["packages/Common/Server/API/UserAPI.ts", "common"],
      ["packages/Common/Tests/Server/API/UserAPI.test.ts", "common-tests"],
      ["packages/Common/Tests/UI/Button.test.tsx", "common-tests-ui"],
      ["packages/Common/Tests/ServerExtra/Edge.test.ts", "common-tests"],
      ["packages/Common/TestsExtra/Helper.ts", "common"],
      ["packages/App/FeatureSet/Dashboard/src/App.tsx", "app"],
      ["packages/App/Tests/FeatureSet/Identity/Auth.test.ts", "app"],
      ["packages/CommonExtra/Index.ts", "other"],
      ["packages/AppExtra/Index.ts", "other"],
      ["packages/NewFutureService/src/index.ts", "other"],
      ["agents/NewFutureAgent/index.js", "other"],
      ["NewTopLevelDir/script.mjs", "other"],
      ["eslint.config.js", "other"],
    ];

    for (const [file, expectedShard] of syntheticFiles) {
      const matched = shards
        .filter((shard) => {
          return matchesShardConfig(file, shard.config);
        })
        .map((shard) => {
          return shard.shard;
        });

      expect([file, matched]).toEqual([file, [expectedShard]]);
    }

    // Vendored third-party files are excluded by every shard.
    const vendoredMatched = shards
      .filter((shard) => {
        return matchesShardConfig(VENDORED_TAILWIND, shard.config);
      })
      .map((shard) => {
        return shard.shard;
      });

    expect(vendoredMatched).toEqual([]);
  });
});

describe(`${WORKFLOW}: Rust parts`, () => {
  let rustFiles = [];
  let crates = [];
  let parts = [];

  // The names of the parts that read a file.
  function partsThatRead(file) {
    return parts
      .filter((part) => {
        return matchesShardConfig(file, part.config);
      })
      .map((part) => {
        return part.shard;
      });
  }

  // Whether every part reads a crate, given its folder.
  function isShared(crate) {
    return Object.hasOwn(SHARED_RUST_CRATES, crate);
  }

  // The part that names no crate, and reads every one the others do not name.
  function catchAll() {
    const unnamed = parts.filter((part) => {
      return !part.config.paths;
    });

    expect(unnamed).toHaveLength(1);

    return unnamed[0];
  }

  beforeAll(() => {
    const tracked = trackedFiles();

    rustFiles = languagesIn(tracked).rust;
    crates = rustCrates(tracked);
    parts = withConfigs(rustPartEntries);
  });

  test("splits rust into parts with a name, a config file and a category of their own", () => {
    expect(parts.length).toBeGreaterThanOrEqual(2);
    expectShardsOfTheirOwn("rust", parts);
  });

  test("every crate and program under rust/ and ee/Rust/ belongs to exactly one part", () => {
    expect(crates.length).toBeGreaterThan(50);
    expect(RUST_WORKSPACES.flatMap(workspaceMembers).sort()).toEqual(crates);

    const misplaced = crates
      .filter((crate) => {
        return !isShared(crate);
      })
      .map((crate) => {
        return [crate, partsThatRead(`${crate}/Cargo.toml`)];
      })
      .filter(([, readBy]) => {
        return readBy.length !== 1;
      });

    expect(misplaced).toEqual([]);
  });

  test("every part reads the shared crates, without which it finds less and stays green", () => {
    const unread = Object.entries(SHARED_RUST_CRATES).flatMap(
      ([crate, reason]) => {
        const readBy = partsThatRead(`${crate}/Cargo.toml`);

        return parts
          .filter((part) => {
            return !readBy.includes(part.shard);
          })
          .map((part) => {
            return `${part.shard} does not read ${crate}, so CodeQL does not see there: ${reason}`;
          });
      },
    );

    expect(unread).toEqual([]);

    for (const [crate, reason] of Object.entries(SHARED_RUST_CRATES)) {
      expect([crate, crates.includes(crate), reason.trim() !== ""]).toEqual([
        crate,
        true,
        true,
      ]);
    }
  });

  test("every Rust file is read by its crate's part, but the crates' integration tests by none", () => {
    const misread = rustFiles
      .map((file) => {
        return [file, partsThatRead(file)];
      })
      .filter(([file, readBy]) => {
        const crate = crates.find((folder) => {
          return matchesPath(file, folder);
        });
        const expected = isRustTest(file)
          ? []
          : partsThatRead(`${crate}/Cargo.toml`);

        return !crate || readBy.join() !== expected.join();
      });

    expect(misread.slice(0, FILES_NAMED)).toEqual([]);
  });

  test("a crate added later is read by the part that names no crate", () => {
    const { shard } = catchAll();

    for (const [file, readBy] of [
      ["rust/crates/ou-added-later/src/lib.rs", [shard]],
      ["rust/crates/ou-added-later/build.rs", [shard]],
      ["rust/crates/ou-added-later/tests/api.rs", []],
      ["rust/bins/added-later/src/main.rs", [shard]],
      ["rust/bins/added-later/tests/start.rs", []],
      ["ee/Rust/ou-added-later/src/lib.rs", [shard]],
      ["ee/Rust/ou-added-later/tests/api.rs", []],
      // A workspace of its own elsewhere in the repository.
      ["agents/added-later/src/main.rs", [shard]],
    ]) {
      expect([file, partsThatRead(file)]).toEqual([file, readBy]);
    }

    // A crate whose name begins like one that is named already.
    for (const crate of crates) {
      const file = `${crate}-added-later/src/lib.rs`;

      expect([file, partsThatRead(file)]).toEqual([file, [shard]]);
    }
  });

  test("each config names whole crates, and leaves out only vendored files, test code and the other parts' own crates", () => {
    const alwaysLeftOut = [...ignoredPaths, ...RUST_TEST_FOLDERS];
    const rest = catchAll();
    const named = parts.filter((part) => {
      return part !== rest;
    });

    for (const part of named) {
      expect([
        part.shard,
        Object.keys(part.config),
        part.config.paths.filter((entry) => {
          return !crates.includes(entry);
        }),
        part.config["paths-ignore"],
      ]).toEqual([part.shard, ["paths", "paths-ignore"], [], alwaysLeftOut]);
    }

    const ownCrates = named
      .flatMap((part) => {
        return part.config.paths;
      })
      .filter((crate) => {
        return !isShared(crate);
      });

    expect(Object.keys(rest.config)).toEqual(["paths-ignore"]);
    expect([...rest.config["paths-ignore"]].sort()).toEqual(
      [...alwaysLeftOut, ...ownCrates].sort(),
    );
  });

  test("test code inside src is left out by cfg(test), as a build leaves it out", () => {
    const upload = analyze.steps.find((step) => {
      return /^github\/codeql-action\/analyze@/.test(step.uses || "");
    });

    expect(upload.env).toEqual({
      CODEQL_EXTRACTOR_RUST_OPTION_CARGO_CFG_OVERRIDES: "-test",
    });
  });

  test("a part in which CodeQL sees no database query, or no value from outside, fails", () => {
    const [check] = analyze.steps.slice(-1);
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "codeql-results-"));

    // The status of the check for a part of which CodeQL counted this.
    function statusFor(counts) {
      const metricResults = Object.entries(counts).map(([text, value]) => {
        return { message: { text }, value };
      });

      fs.writeFileSync(
        path.join(directory, "rust.sarif"),
        JSON.stringify({ runs: [{ properties: { metricResults } }] }),
      );

      return spawnSync("bash", ["--norc", "-e", "-c", check.run], {
        encoding: "utf8",
        env: { ...process.env, RESULTS: path.join(directory, "rust.sarif") },
      }).status;
    }

    try {
      expect(check.if).toBe("matrix.language == 'rust'");
      expect(check.env).toEqual({
        RESULTS: "${{ steps.analysis.outputs.sarif-output }}/rust.sarif",
      });

      const seen = {
        SqlInjection: 900,
        "Taint sources - active": 400,
        Xss: 0,
      };

      expect(statusFor(seen)).toBe(0);
      expect(statusFor({ ...seen, SqlInjection: 0 })).not.toBe(0);
      expect(statusFor({ ...seen, "Taint sources - active": 0 })).not.toBe(0);
      expect(statusFor({ "Taint sources - active": 400 })).not.toBe(0);
      expect(statusFor({})).not.toBe(0);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("no part holds more lines than its extractor has the memory for", () => {
    const { byShard } = partitionFilesByShards(rustFiles, parts);

    for (const part of parts) {
      const lines = byShard[part.shard].reduce((sum, file) => {
        return sum + countLines(file);
      }, 0);

      expect({
        part: part.shard,
        lines,
        fits: lines <= MAX_RUST_PART_LINES,
      }).toEqual({ part: part.shard, lines, fits: true });
    }
  });
});

describe(`${WORKFLOW}: the languages it scans`, () => {
  // The languages CodeQL analyses that the repository holds code in.
  let repositoryLanguages = {};

  beforeAll(() => {
    repositoryLanguages = languagesIn(trackedFiles());
  });

  test("scans every language the repository holds code in, or leaves it out with the reason", () => {
    expect(
      languagesUnaccountedFor(
        repositoryLanguages,
        scannedLanguages(),
        LEFT_OUT_LANGUAGES,
      ),
    ).toEqual([]);
  });

  test("each language it scans has code outside the paths code scanning skips", () => {
    // An analysis that finds no code fails, on every pull request.
    for (const language of scannedLanguages()) {
      expect([language, Boolean(repositoryLanguages[language])]).toEqual([
        language,
        true,
      ]);
    }
  });

  test("leaves out only languages neither setup scans and the repository holds code in, each with a reason", () => {
    for (const [language, reason] of Object.entries(LEFT_OUT_LANGUAGES)) {
      expect([
        language,
        scannedLanguages().includes(language),
        DEFAULT_SETUP_MATRIX.some((entry) => {
          return entry.language === language;
        }),
        // A language whose code is gone comes off the list with it.
        Boolean(repositoryLanguages[language]),
        reason.trim() !== "",
      ]).toEqual([language, false, false, true, true]);
    }
  });
});

describe(CONFIG_FILE, () => {
  test("only leaves directories out: no queries, packs, filters or threat models of its own", () => {
    /*
     * Any of those would change what default setup analysed - its default
     * query suite and remote threat model - and its alerts would no longer
     * carry over.
     */
    expect(Object.keys(config)).toEqual(["paths-ignore"]);
  });

  test("leaves out the third-party browser assets vendored for offline installs, and nothing else", () => {
    expect(ignoredPaths).toEqual(["packages/Common/Static/Vendor"]);
  });

  test("leaves out the vendored Tailwind build, where code scanning's open alerts in vendored code were", () => {
    expect(
      ignoredPaths.filter((ignored) => {
        return isSkipped(VENDORED_TAILWIND, [ignored]);
      }),
    ).toEqual(["packages/Common/Static/Vendor"]);
    expect(fs.existsSync(path.join(REPO_ROOT, VENDORED_TAILWIND))).toBe(true);
  });

  test("names each directory by its plain path, and each is a directory of the repository", () => {
    for (const ignored of ignoredPaths) {
      expect([ignored, isPlainPath(ignored)]).toEqual([ignored, true]);
      expect([
        ignored,
        fs.statSync(path.join(REPO_ROOT, ignored)).isDirectory(),
      ]).toEqual([ignored, true]);
    }
  });

  test("leaves out only directories whose README says they hold vendored third-party files that code scanning skips", () => {
    for (const ignored of ignoredPaths) {
      const readmePath = path.join(REPO_ROOT, ignored, "README.md");

      expect([ignored, fs.existsSync(readmePath)]).toEqual([ignored, true]);

      const readme = fs.readFileSync(readmePath, "utf8");

      expect([
        ignored,
        THIRD_PARTY.test(readme),
        VENDORED.test(readme),
      ]).toEqual([ignored, true, true]);
      // So whoever reads the directory knows code scanning does not.
      expect([ignored, readme.includes(CONFIG_FILE)]).toEqual([ignored, true]);
    }
  });

  test("every file of a directory it leaves out is named, with its source, in that directory's README", () => {
    /*
     * The list cannot grow to hide OneUptime's own code, and neither can the
     * directories on it: a file added to one without its line in the README's
     * Contents fails here.
     */
    for (const ignored of ignoredPaths) {
      const directory = path.join(REPO_ROOT, ignored);

      expect(filesUnder(directory).length).toBeGreaterThan(0);
      expect([ignored, undocumentedFiles(directory)]).toEqual([ignored, []]);
    }
  });

  test("every file a README of a directory it leaves out names is there", () => {
    for (const ignored of ignoredPaths) {
      const directory = path.join(REPO_ROOT, ignored);

      expect(
        contentsOf(fs.readFileSync(path.join(directory, "README.md"), "utf8"))
          .length,
      ).toBeGreaterThan(0);
      expect([ignored, missingContents(directory)]).toEqual([ignored, []]);
    }
  });

  test("the product code guard reads this list, so it skips exactly what code scanning skips", () => {
    expect(
      fs
        .readFileSync(path.join(REPO_ROOT, PRODUCT_CODE_GUARD), "utf8")
        .includes(`"${CONFIG_FILE}"`),
    ).toBe(true);
  });
});

describe("the checks on the directories code scanning leaves out", () => {
  let root = "";

  // A directory holding the files given, by their paths from it.
  function directoryWith(name, files) {
    const directory = path.join(root, name);

    for (const [file, text] of Object.entries(files)) {
      fs.mkdirSync(path.dirname(path.join(directory, file)), {
        recursive: true,
      });
      fs.writeFileSync(path.join(directory, file), text);
    }

    return directory;
  }

  const README = [
    "# Vendored scripts",
    "",
    "Third-party scripts, vendored as published.",
    "",
    "## Contents",
    "",
    "| Path            | Source            |",
    "| --------------- | ----------------- |",
    "| `chart/`        | chart.js 4, npm   |",
    "| `lib/plot.js`   | plot.js 2.1, npm  |",
    "| `lib/table.js`  |                   |",
    "",
    "## Refreshing",
    "",
    "| `notes.js` | not in Contents |",
    "",
  ].join("\n");

  beforeAll(() => {
    root = fs.mkdtempSync(path.join(os.tmpdir(), "codeql-vendored-"));
  });

  afterAll(() => {
    fs.rmSync(root, { recursive: true, force: true });
  });

  test("a README's Contents is read from its table, with each file's source", () => {
    expect(contentsOf(README)).toEqual([
      { path: "chart/", source: "chart.js 4, npm" },
      { path: "lib/plot.js", source: "plot.js 2.1, npm" },
      { path: "lib/table.js", source: "" },
    ]);
    expect(contentsOf("# A README with no Contents\n")).toEqual([]);
  });

  test("a file the Contents does not name, or names without a source, is undocumented", () => {
    const directory = directoryWith("vendored", {
      "README.md": README,
      "chart/chart.umd.js": "",
      "chart/locales/fr.js": "",
      "lib/plot.js": "",
      "lib/table.js": "",
      "notes.js": "",
      "own-code.ts": "",
    });

    expect(undocumentedFiles(directory)).toEqual([
      "lib/table.js",
      "notes.js",
      "own-code.ts",
    ]);
    expect(missingContents(directory)).toEqual([]);
  });

  test("a file the Contents names that is not there is reported", () => {
    const directory = directoryWith("upgraded", {
      "README.md": README,
      "chart/chart.umd.js": "",
      "lib/plot-2.2.js": "",
    });

    expect(missingContents(directory)).toEqual(["lib/plot.js", "lib/table.js"]);
  });

  test("an entry is a plain path only without pattern characters, relative steps or a trailing slash", () => {
    expect(isPlainPath("packages/Common/Server/Static/Vendor")).toBe(true);

    for (const entry of [
      "",
      "**/Vendor",
      "packages/*/Vendor",
      "packages/Common/Server/Static/Vendor/",
      "./packages/Common/Server/Static/Vendor",
      "../Vendor",
      "/packages/Common/Server/Static/Vendor",
      "packages/Common/../Common/Server/Static/Vendor",
      "packages//Common",
      "packages\\Common",
      "packages/[Cc]ommon",
      42,
    ]) {
      expect([entry, isPlainPath(entry)]).toEqual([entry, false]);
    }
  });
});

describe("the checks on the languages files hold code in", () => {
  test("a file is read as the language CodeQL reads it as, by where it is, its name or its extension", () => {
    for (const [file, language] of [
      [".github/workflows/codeql.yml", "actions"],
      [".github/workflows/test.ops.yaml", "actions"],
      [".github/actions/npm-install/action.yml", "actions"],
      // GitHub runs only the workflows directly in .github/workflows.
      [".github/workflows/templates/job.yml", null],
      [".github/codeql/codeql-config.yml", null],
      ["Scripts/GHA/publish/my-action.yml", null],
      [
        "packages/Probe/Utils/Monitors/SyntheticRuntime/Native/synthetic-no-sync.c",
        "c-cpp",
      ],
      ["agents/ebpf/probe.h", "c-cpp"],
      ["Examples/otel-dotnet/Program.cs", "csharp"],
      ["Examples/otel-dotnet/otel-dotnet.csproj", null],
      ["Scripts/TerraformProvider/StaticFiles/jsonenvelope.go", "go"],
      [
        "packages/App/FeatureSet/MobileRecorder/android/src/main/java/com/oneuptime/replay/OneUptimeReplayPackage.java",
        "java-kotlin",
      ],
      ["packages/App/FeatureSet/MobileRecorder/android/build.gradle", null],
      [
        "packages/App/FeatureSet/Dashboard/src/App.tsx",
        "javascript-typescript",
      ],
      [
        "packages/Probe/Tests/TestingUtils/FakeTcpdump.cjs",
        "javascript-typescript",
      ],
      ["Tests/Ops/agent-ebpf-e2e/analyze.py", "python"],
      ["Gemfile", "ruby"],
      ["oneuptime.gemspec", "ruby"],
      /*
       * GitHub's language detection counts a podspec as Ruby, so default
       * setup tried Ruby on 14 September 2026 - but it is not a file CodeQL
       * reads as Ruby, and that analysis failed.
       */
      [
        "packages/App/FeatureSet/MobileRecorder/OneUptimeReactNativeReplay.podspec",
        null,
      ],
      ["agents/collector/src/main.rs", "rust"],
      ["agents/collector/Cargo.toml", null],
      [
        "packages/App/FeatureSet/MobileRecorder/ios/OneUptimeReplayViewTreeModule.swift",
        "swift",
      ],
      [
        "packages/App/FeatureSet/MobileRecorder/ios/OneUptimeReplayViewTreeModule.m",
        null,
      ],
      ["rust/crates/ou-home/templates/index.html.j2", null],
      ["package.json", null],
      ["README.md", null],
    ]) {
      expect([file, codeQlLanguageOf(file)]).toEqual([file, language]);
    }
  });

  test("files code scanning skips hold no language's code, but a path that only begins the same way does", () => {
    expect(
      languagesIn([
        "packages/Common/Static/Vendor/tailwind/tailwind-3.4.5.js",
        "packages/Common/Static/Vendor/highlight/languages/go.min.js",
        "packages/Common/Static/VendorAssets.js",
        "packages/Common/Static/Vendor.py",
      ]),
    ).toEqual({
      "javascript-typescript": ["packages/Common/Static/VendorAssets.js"],
      python: ["packages/Common/Static/Vendor.py"],
    });
    // A path naming one file skips that file, and no other.
    expect(
      languagesIn(
        ["scripts/tool.js", "scripts/tool.jsx", "scripts/other.py"],
        ["scripts/tool.js"],
      ),
    ).toEqual({
      "javascript-typescript": ["scripts/tool.jsx"],
      python: ["scripts/other.py"],
    });
  });

  test("a language that is neither scanned nor left out is reported, with its first files", () => {
    const rust = Array.from({ length: FILES_NAMED + 1 }, (unused, index) => {
      return `agents/collector/src/module${index}.rs`;
    });
    const swift =
      "packages/App/FeatureSet/MobileRecorder/ios/OneUptimeReplayViewTreeModule.swift";
    const languages = languagesIn([
      ".github/workflows/build.yml",
      "Tests/Ops/agent-ebpf-e2e/analyze.py",
      swift,
      ...rust,
    ]);

    // The matrix without python, as it was: python goes unscanned.
    expect(
      languagesUnaccountedFor(languages, ["actions"], { swift: "A reason." }),
    ).toEqual([
      ["python", ["Tests/Ops/agent-ebpf-e2e/analyze.py"]],
      ["rust", rust.slice(0, FILES_NAMED)],
    ]);
    expect(
      languagesUnaccountedFor(languages, ["actions", "python", "rust"], {}),
    ).toEqual([["swift", [swift]]]);
  });
});
