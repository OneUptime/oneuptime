"use strict";

/**
 * Developer and release guides keep pointing at files that exist.
 *
 * When a file moves or is removed (such as the Node server moving to Rust, or
 * release guides moving under Docs/releasing/), Markdown links and backticked
 * repository paths in RELEASING.md, ee/README.md, Docs/releasing/*.md,
 * Docs/migrations/README.md, and Docs/analytics/*.md can quietly go stale and
 * send an operator or contributor to a path that no longer exists.
 *
 * This guard scans every local Markdown link and every repo-rooted path in
 * inline backticks outside fenced code blocks in those guides, and asserts
 * that each target stays inside the repository root and exists on disk.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

const GUIDE_FILES = [
  "RELEASING.md",
  "ee/README.md",
  "Docs/migrations/README.md",
  ...fs
    .readdirSync(path.join(REPO_ROOT, "Docs", "releasing"))
    .filter((name) => {
      return name.endsWith(".md");
    })
    .sort()
    .map((name) => {
      return `Docs/releasing/${name}`;
    }),
];

const REPO_PREFIXES = [
  "packages/",
  "rust/",
  "ee/",
  "Scripts/",
  "Docs/",
  "HelmChart/",
  "Tests/",
  "agents/",
  ".github/",
];

const MARKDOWN_LINK = /\]\(([^()\s]+)\)/g;
const INLINE_BACKTICK = /`([^`\n]+)`/g;
const DYNAMIC_OR_NON_PATH = /[*<>{}\s$:]|node_modules/;

function isInsideRepo(candidatePath, repoRoot) {
  const normalizedRoot = path.resolve(repoRoot);
  const normalizedCandidate = path.resolve(candidatePath);

  return (
    normalizedCandidate === normalizedRoot ||
    normalizedCandidate.startsWith(normalizedRoot + path.sep)
  );
}

function scanGuideText(relativeGuidePath, text, repoRoot) {
  const guideAbsDir = path.dirname(path.join(repoRoot, relativeGuidePath));
  const brokenLinks = [];
  const brokenBackticks = [];
  let inFence = false;

  const lines = text.split("\n");

  for (let index = 0; index < lines.length; index++) {
    const line = lines[index];
    const lineNumber = index + 1;

    if (line.trim().startsWith("```")) {
      inFence = !inFence;
      continue;
    }

    if (inFence) {
      continue;
    }

    for (const match of line.matchAll(MARKDOWN_LINK)) {
      const target = match[1];

      if (
        target.startsWith("http://") ||
        target.startsWith("https://") ||
        target.startsWith("mailto:") ||
        target.startsWith("#")
      ) {
        continue;
      }

      const pathPart = target.split("#")[0];

      if (!pathPart) {
        continue;
      }

      const resolved = pathPart.startsWith("/")
        ? path.resolve(repoRoot, pathPart.slice(1))
        : path.resolve(guideAbsDir, pathPart);

      if (!isInsideRepo(resolved, repoRoot) || !fs.existsSync(resolved)) {
        brokenLinks.push(`${relativeGuidePath}:${lineNumber} -> ${target}`);
      }
    }

    for (const match of line.matchAll(INLINE_BACKTICK)) {
      const token = match[1].trim();

      if (
        !REPO_PREFIXES.some((prefix) => {
          return token.startsWith(prefix);
        })
      ) {
        continue;
      }

      if (DYNAMIC_OR_NON_PATH.test(token)) {
        continue;
      }

      const resolved = path.resolve(repoRoot, token);

      if (!isInsideRepo(resolved, repoRoot) || !fs.existsSync(resolved)) {
        brokenBackticks.push(`${relativeGuidePath}:${lineNumber} -> ${token}`);
      }
    }
  }

  return { brokenLinks, brokenBackticks };
}

describe("developer and release guides", () => {
  test("every local Markdown link and backticked repository path resolves inside the repository", () => {
    const brokenLinks = [];
    const brokenBackticks = [];

    for (const guide of GUIDE_FILES) {
      const fullPath = path.join(REPO_ROOT, guide);
      const text = fs.readFileSync(fullPath, "utf8");
      const result = scanGuideText(guide, text, REPO_ROOT);

      brokenLinks.push(...result.brokenLinks);
      brokenBackticks.push(...result.brokenBackticks);
    }

    expect({ brokenLinks, brokenBackticks }).toEqual({
      brokenLinks: [],
      brokenBackticks: [],
    });
  });

  test("the scanner catches broken links, paths escaping the repository root, and broken backtick paths", () => {
    const sample = [
      "See [moved](packages/Common/Server/Config/Settings.ts).",
      "See [escaped](../../../../../../AGENTS.md).",
      "Edit `packages/Home/Views/pricing.ejs` directly.",
      "```bash",
      "# Inside a code fence is ignored: `packages/Home/Views/ignored.ejs`",
      "```",
    ].join("\n");

    const result = scanGuideText("Docs/releasing/sample.md", sample, REPO_ROOT);

    expect(result.brokenLinks).toEqual([
      "Docs/releasing/sample.md:1 -> packages/Common/Server/Config/Settings.ts",
      "Docs/releasing/sample.md:2 -> ../../../../../../AGENTS.md",
    ]);
    expect(result.brokenBackticks).toEqual([
      "Docs/releasing/sample.md:3 -> packages/Home/Views/pricing.ejs",
    ]);
  });
});
