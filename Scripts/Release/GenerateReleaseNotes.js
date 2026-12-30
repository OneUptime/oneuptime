#!/usr/bin/env node

/*
 * Writes the notes of a GitHub release from what it ships: every pull request
 * and every commit pushed straight to main between the last published
 * release and the commit being released, sorted by what they mean to the
 * person reading the release page.
 *
 * Nobody labels pull requests here, so the sorting is done from their titles,
 * which the repository writes in two ways. `feat(exceptions): saved views`
 * names its section and its area outright; `Security Events: playbooks that
 * branch` names only its area, and lands under New and improved unless its
 * words say otherwise. A label wins over a title (SECTION_OF_LABEL), the
 * `ignore` label leaves a pull request out, and a `!` after the type or scope
 * (`feat(helm)!: ...`) puts it under Breaking changes.
 *
 * The range is always named: the end is the commit the run built, and the
 * start is the newest published release older than this one. Nothing is worked
 * out from the newest tag, because a draft has no tag: that is how each
 * release's page came to list the release before it. A release's pull request
 * is squashed into `release`: what it brought is read from the pull request
 * (ReleaseHistory.js).
 *
 * A release that moves ClickHouse, PostgreSQL or Valkey to another image says
 * so above its changes, with the old and the new version (#12892). The images
 * are read from docker-compose.base.yml and the chart's values.yaml at both
 * ends of the range, so a bump that lands under Maintenance is listed too.
 *
 * Usage, here or on a published release whose notes need writing again:
 *
 *   GH_TOKEN=$(gh auth token) node Scripts/Release/GenerateReleaseNotes.js \
 *     --version 14.0.98 --output notes.md
 *   gh release edit 14.0.98 --notes-file notes.md
 *
 * With --to main and no --version, it shows what the next release will say.
 *
 * Options:
 *   --version <x.y.z>    the release (default: the VERSION file)
 *   --to <ref>           the commit it is built from (default: GITHUB_SHA,
 *                        else the release's tag)
 *   --from <tag>         the release to compare it with (default: the newest
 *                        published release older than --version)
 *   --repo <owner/name>  the repository (default: GITHUB_REPOSITORY, else
 *                        OneUptime/oneuptime)
 *   --output <path>      where to write the notes (default: standard output)
 *   --toolchain <text>   what the infrastructure agent was built with, as
 *                        Scripts/Release/ReleaseToolchain.js describes it
 *                        ("Go 1.27.4, GoReleaser v2.20.3 and syft v1.57.2"):
 *                        the notes name it, so the release can be built again
 *                        the same way (#11464). Left out when empty
 *   --fallback-on-error  when GitHub cannot be read, warn and write notes that
 *                        link to the changes, rather than fail. The release
 *                        job passes this: a release that has spent 90 minutes
 *                        building is not held back for its notes
 */

const fs = require("fs");
const path = require("path");
const { commitsShipped } = require("./ReleaseHistory");

const GITHUB_API = "https://api.github.com";
const UPGRADE_GUIDE = "https://oneuptime.com/docs/installation/upgrading";
const DATASTORE_GUIDE = `${UPGRADE_GUIDE}#datastore-versions`;
const DEFAULT_REPOSITORY = "OneUptime/oneuptime";
const VERSION_FILE = path.join(__dirname, "..", "..", "VERSION");

// GitHub refuses a release body over 125,000 characters. A release that does
// that fails the draft step, so the notes stop short of it (assembleNotes).
const MAX_NOTES_LENGTH = 120000;

const COMMITS_PER_QUERY = 50;
const REQUEST_TIMEOUT_IN_MS = 60000;
const RETRY_DELAYS_IN_MS = [5000, 15000, 30000];

const PLAIN_VERSION = /^v?(\d+)\.(\d+)\.(\d+)$/;

/*
 * In the order a reader wants them. Maintenance is folded: it is there for
 * anyone who wants all of it, and it is nothing a person using OneUptime sees.
 */
const SECTIONS = [
  {
    key: "breaking",
    title: "⚠️ Breaking changes",
    one: "breaking change",
    many: "breaking changes",
  },
  {
    key: "features",
    title: "✨ New and improved",
    one: "new or improved feature",
    many: "new or improved features",
  },
  {
    key: "fixes",
    title: "🐛 Bug fixes",
    one: "bug fix",
    many: "bug fixes",
  },
  {
    key: "performance",
    title: "⚡ Performance",
    one: "performance improvement",
    many: "performance improvements",
  },
  {
    key: "docs",
    title: "📚 Documentation",
    one: "documentation update",
    many: "documentation updates",
  },
  {
    key: "maintenance",
    title: "🧰 Maintenance",
    one: "maintenance change",
    many: "maintenance changes",
    folded: true,
  },
];

// Maps, here and below: a title can start with any word, "constructor" too.
const SECTION_OF_TYPE = new Map([
  ["feat", "features"],
  ["feature", "features"],
  ["fix", "fixes"],
  ["bug", "fixes"],
  ["bugfix", "fixes"],
  ["hotfix", "fixes"],
  ["revert", "fixes"],
  ["perf", "performance"],
  ["performance", "performance"],
  ["doc", "docs"],
  ["docs", "docs"],
  ["documentation", "docs"],
  ["build", "maintenance"],
  ["chore", "maintenance"],
  ["ci", "maintenance"],
  ["dependencies", "maintenance"],
  ["deps", "maintenance"],
  ["refactor", "maintenance"],
  ["style", "maintenance"],
  ["test", "maintenance"],
  ["tests", "maintenance"],
]);

const SECTION_OF_LABEL = new Map([
  ["bug", "fixes"],
  ["dependencies", "maintenance"],
  ["documentation", "docs"],
  ["enhancement", "features"],
  ["feature", "features"],
  ["fix", "fixes"],
  ["test", "maintenance"],
]);

const LEFT_OUT_LABEL = "ignore";

/*
 * Areas of the repository, not of the product: `fix(ci): ...` mends the
 * pipeline, and nothing a person using OneUptime has noticed. `workflows` is
 * not here: that is a product.
 */
const INTERNAL_AREAS = new Set([
  "build",
  "ci",
  "deps",
  "dev",
  "e2e",
  "gha",
  "lint",
  "ops",
  "release",
  "test",
  "tests",
]);

// Spellings of an area that a title's words would not arrive at on their own.
const AREA_NAMES = new Map([
  ["alert", "Alerts"],
  ["clickhouse", "ClickHouse"],
  ["dashboard", "Dashboards"],
  ["ee", "Enterprise"],
  ["github", "GitHub"],
  ["gitlab", "GitLab"],
  ["graphql", "GraphQL"],
  ["home", "Website"],
  ["i18n", "Translations"],
  ["incident", "Incidents"],
  ["iot", "IoT"],
  ["k8s", "Kubernetes"],
  ["mobile", "Mobile App"],
  ["mobile app", "Mobile App"],
  ["monitor", "Monitors"],
  ["on-call", "On-Call"],
  ["opentelemetry", "OpenTelemetry"],
  ["runner", "Runners"],
  ["security events", "Security"],
  ["security-events", "Security"],
  ["self-hosted", "Self-Hosted"],
  ["status-page", "Status Pages"],
  ["status page", "Status Pages"],
  ["vmware", "VMware"],
  ["workflow", "Workflows"],
]);

const UPPERCASE_WORDS = new Set([
  "ai",
  "api",
  "ci",
  "cli",
  "e2e",
  "llm",
  "mcp",
  "scim",
  "seo",
  "sms",
  "sso",
  "ui",
]);

const LOWERCASE_WORDS = new Set(["kubectl", "npm"]);

const CONVENTIONAL_TITLE = /^([a-z][a-z0-9]*)(?:\(([^)]*)\))?(!)?:\s+(.+)$/i;
const AREA_TITLE = /^([^:]{2,40}): (.+)$/;
const NOT_AN_AREA = /[,()[\]"'`#]/;
const WORDS_OF_A_FOLLOW_UP = /(^|\s+)(follow-ups?|next)$/i;
const OPENS_LIKE_A_FIX = /^(fix|fixes|fixed|revert)\b/i;
const MAX_WORDS_IN_AN_AREA = 3;

// The pull request `release` is gated on is not a change: everything in it is
// listed already. Any other pull request into `release` is a hotfix.
const RELEASE_GATE_TITLE = /^release\b/i;
const VERSION_BUMP = /^chore(\([^)]*\))?: bump version\b/i;

function parseVersion(tag) {
  const match = PLAIN_VERSION.exec(tag);
  return match ? match.slice(1).map(Number) : null;
}

function compareVersions(left, right) {
  for (let index = 0; index < left.length; index += 1) {
    if (left[index] !== right[index]) {
      return left[index] - right[index];
    }
  }
  return 0;
}

// The newest release a reader has seen before this one. A draft or prerelease
// has been seen by nobody, and an unfinished run leaves drafts behind.
function findPreviousRelease(releases, version) {
  const current = parseVersion(version);
  if (!current) {
    throw new Error(`"${version}" is not a release version`);
  }

  let previous = null;
  for (const release of releases) {
    const parsed = parseVersion(release.tag_name);
    if (
      parsed &&
      !release.draft &&
      !release.prerelease &&
      compareVersions(parsed, current) < 0 &&
      (!previous || compareVersions(parsed, previous.parsed) > 0)
    ) {
      previous = { tag: release.tag_name, parsed };
    }
  }

  return previous ? previous.tag : null;
}

function capitalize(word) {
  return word.charAt(0).toUpperCase() + word.slice(1);
}

function nameOfArea(area) {
  const key = area.toLowerCase();
  if (AREA_NAMES.has(key)) {
    return AREA_NAMES.get(key);
  }
  if (area !== key) {
    // Someone chose these capitals: "UI polish", "Security Events".
    return area;
  }
  return key
    .split(/[-\s]+/)
    .map((word) => {
      return UPPERCASE_WORDS.has(word) ? word.toUpperCase() : capitalize(word);
    })
    .join(" ");
}

function partsOfArea(area) {
  return area
    .split(",")
    .map((part) => {
      return part.trim();
    })
    .filter(Boolean);
}

function areaName(area) {
  return partsOfArea(area).map(nameOfArea).join(", ");
}

function isInternalArea(area) {
  const parts = partsOfArea(area);
  return (
    parts.length > 0 &&
    parts.every((part) => {
      return INTERNAL_AREAS.has(part.toLowerCase());
    })
  );
}

function isAreaName(words) {
  return (
    !NOT_AN_AREA.test(words) &&
    words.split(/\s+/).length <= MAX_WORDS_IN_AN_AREA
  );
}

/*
 * What a title says, as { section, area, text, breaking }. A title that fits
 * neither form keeps every word and has no area: the notes would rather show
 * it as it was written than guess.
 */
function parseTitle(title) {
  const cleaned = title.replace(/\s+/g, " ").trim();
  const sectionOfWords = OPENS_LIKE_A_FIX.test(cleaned) ? "fixes" : "features";

  const conventional = CONVENTIONAL_TITLE.exec(cleaned);
  if (conventional) {
    const [, type, scope, breaking, text] = conventional;
    const section = SECTION_OF_TYPE.get(type.toLowerCase());
    if (section) {
      return {
        section: scope && isInternalArea(scope) ? "maintenance" : section,
        area: scope ? areaName(scope) : null,
        text,
        breaking: Boolean(breaking),
      };
    }
  }

  const named = AREA_TITLE.exec(cleaned);
  if (named && isAreaName(named[1])) {
    const area = named[1].replace(WORDS_OF_A_FOLLOW_UP, "");
    return {
      section: isInternalArea(area) ? "maintenance" : sectionOfWords,
      area: area ? areaName(area) : null,
      text: named[2],
      breaking: false,
    };
  }

  return {
    section: sectionOfWords,
    area: null,
    text: cleaned,
    breaking: false,
  };
}

function sectionOf(parsed, labels) {
  if (parsed.breaking) {
    return "breaking";
  }

  const labelled = labels
    .map((label) => {
      return SECTION_OF_LABEL.get(label.toLowerCase());
    })
    .find(Boolean);

  return labelled || parsed.section;
}

// Titles are lower case after their prefix; "iOS" and "npm" stay as they are.
function startSentence(text) {
  const firstWord = text.split(" ")[0];
  const plainWord = /^[a-z][a-z'-]*[,:;]?$/.test(firstWord);

  if (!plainWord || LOWERCASE_WORDS.has(firstWord.replace(/[,:;]$/, ""))) {
    return text;
  }
  return capitalize(text);
}

function escapeWord(word) {
  /*
   * A code span, because GitHub reads anything else in these as markup:
   * `/install/<agent>` loses `<agent>` as an unknown tag, and `@hono/node-server`
   * mentions whoever holds the name.
   */
  if (word.includes("<") || /(^|\W)@\w/.test(word)) {
    return `\`${word}\``;
  }
  return word.replace(/[\\*~[\]]|(?<![a-z0-9])_|_(?![a-z0-9])/gi, "\\$&");
}

// A title is text, whatever it looks like; only its code spans stay as written.
function escapeMarkdown(text) {
  return text
    .split(/(`[^`]+`)/)
    .map((piece, index) => {
      if (index % 2 === 1) {
        return piece;
      }
      return piece.split(/(\s+)/).map(escapeWord).join("");
    })
    .join("");
}

function isReleaseGate(pullRequest) {
  return (
    pullRequest.baseRefName === "release" &&
    RELEASE_GATE_TITLE.test(pullRequest.title)
  );
}

// Whether `commit` is all of a merged pull request in one.
function isSquashOf(commit, pullRequest) {
  return Boolean(
    pullRequest.merged &&
      pullRequest.mergeCommit &&
      pullRequest.mergeCommit.oid === commit.sha,
  );
}

/*
 * Sorts the commits of a release into the pull requests that brought them and
 * the commits pushed straight to main. GitHub answers a commit pushed to
 * main with the gate pull request that later carried it, so the gate is no
 * answer at all: those commits are the ones the notes must not lose (fixes
 * made on main just before a cut). The gate's own commit on `release`, the
 * version bump and merges of branches into each other change nothing of
 * their own.
 */
function sortChanges(commits, pullRequestsOfCommits) {
  const pullRequests = new Map();
  const directCommits = [];

  for (const commit of commits) {
    const found = pullRequestsOfCommits.get(commit.sha) || [];
    const merged = found.filter((pullRequest) => {
      return pullRequest.merged && !isReleaseGate(pullRequest);
    });

    if (merged.length > 0) {
      for (const pullRequest of merged) {
        pullRequests.set(pullRequest.number, pullRequest);
      }
    } else if (
      commit.parents.length < 2 &&
      !VERSION_BUMP.test(subjectOf(commit)) &&
      !found.some((pullRequest) => {
        return isSquashOf(commit, pullRequest);
      })
    ) {
      directCommits.push(commit);
    }
  }

  return {
    pullRequests: [...pullRequests.values()].sort((left, right) => {
      return left.number - right.number;
    }),
    directCommits,
  };
}

function subjectOf(commit) {
  return commit.commit.message.split("\n")[0];
}

function labelsOf(pullRequest) {
  return pullRequest.labels.nodes.map((label) => {
    return label.name;
  });
}

function entryOf(title, labels, reference) {
  const parsed = parseTitle(title);
  return {
    section: sectionOf(parsed, labels),
    area: parsed.area,
    text: parsed.text,
    reference,
  };
}

/*
 * A pull request as this repository's release page names it, "#123", which
 * GitHub links to the pull request. The Terraform provider's release page,
 * in a repository of its own, names it in full instead
 * (Scripts/TerraformProvider/GenerateReleaseNotes.js): there, "#123" would
 * be the provider repository's.
 */
function referenceInThisRepository(pullRequest) {
  return `#${pullRequest.number}`;
}

function buildEntries(
  { pullRequests, directCommits },
  repository,
  referenceOf = referenceInThisRepository,
) {
  const entries = pullRequests
    .filter((pullRequest) => {
      return !labelsOf(pullRequest).includes(LEFT_OUT_LABEL);
    })
    .map((pullRequest) => {
      return entryOf(
        pullRequest.title,
        labelsOf(pullRequest),
        referenceOf(pullRequest),
      );
    });

  const seen = new Set();
  for (const commit of directCommits) {
    const subject = subjectOf(commit);
    // A fix made on main and picked onto `release` is one change.
    if (!seen.has(subject)) {
      seen.add(subject);
      const url = `https://github.com/${repository}/commit/${commit.sha}`;
      entries.push(entryOf(subject, [], `[${commit.sha.slice(0, 7)}](${url})`));
    }
  }

  return entries;
}

// The people to thank, by login. GitHub shows their avatars under the notes.
function findContributors({ pullRequests, directCommits }) {
  const logins = new Set();

  for (const { author } of pullRequests) {
    if (author && author.__typename !== "Bot") {
      logins.add(author.login);
    }
  }
  for (const { author } of directCommits) {
    if (author && author.type !== "Bot") {
      logins.add(author.login);
    }
  }

  return [...logins]
    .filter((login) => {
      return !login.endsWith("[bot]");
    })
    .sort((left, right) => {
      return left.localeCompare(right);
    });
}

function renderEntry(entry) {
  return `${escapeMarkdown(startSentence(entry.text))} (${entry.reference})`;
}

// The busiest area comes first, and an area of one needs no list of its own.
function renderEntries(entries) {
  const areas = new Map();
  const withoutAnArea = [];

  for (const entry of entries) {
    if (entry.area) {
      const key = entry.area.toLowerCase();
      if (!areas.has(key)) {
        areas.set(key, { name: entry.area, entries: [] });
      }
      areas.get(key).entries.push(entry);
    } else {
      withoutAnArea.push(entry);
    }
  }

  const lines = [];
  const ordered = [...areas.values()].sort((left, right) => {
    return (
      right.entries.length - left.entries.length ||
      left.name.localeCompare(right.name)
    );
  });

  for (const area of ordered) {
    const name = escapeMarkdown(area.name);
    if (area.entries.length === 1) {
      lines.push(`- **${name}:** ${renderEntry(area.entries[0])}`);
    } else {
      lines.push(`- **${name}**`);
      for (const entry of area.entries) {
        lines.push(`  - ${renderEntry(entry)}`);
      }
    }
  }
  for (const entry of withoutAnArea) {
    lines.push(`- ${renderEntry(entry)}`);
  }

  return lines.join("\n");
}

function renderSection(section, entries) {
  const list = renderEntries(entries);
  if (section.folded) {
    const summary = `${section.title} (${entries.length})`;
    return `<details>\n<summary>${summary}</summary>\n\n${list}\n\n</details>`;
  }
  return `## ${section.title}\n\n${list}`;
}

function joinInWords(items) {
  if (items.length < 2) {
    return items.join("");
  }
  return `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
}

function busiestAreas(entries) {
  const counts = new Map();
  for (const { area } of entries) {
    if (area) {
      counts.set(area, (counts.get(area) || 0) + 1);
    }
  }

  return [...counts.entries()]
    .filter(([, count]) => {
      return count > 1;
    })
    .sort((left, right) => {
      return right[1] - left[1] || left[0].localeCompare(right[0]);
    })
    .slice(0, 3)
    .map(([area]) => {
      return escapeMarkdown(area);
    });
}

function renderSummary({ entries, previous, repository }) {
  const since = `[${previous}](https://github.com/${repository}/releases/tag/${previous})`;

  if (entries.length === 0) {
    return `No changes since ${since}.`;
  }

  const counts = SECTIONS.map((section) => {
    const count = entries.filter((entry) => {
      return entry.section === section.key;
    }).length;
    return { count, section };
  })
    .filter(({ count }) => {
      return count > 0;
    })
    .map(({ count, section }) => {
      return `${count} ${count === 1 ? section.one : section.many}`;
    });

  const changes =
    entries.length === 1 ? "1 change" : `${entries.length} changes`;
  const summary = `**${changes} since ${since}:** ${joinInWords(counts)}.`;

  const areas = busiestAreas(
    entries.filter((entry) => {
      return entry.section !== "maintenance";
    }),
  );
  return areas.length > 1
    ? `${summary} The busiest areas: ${joinInWords(areas)}.`
    : summary;
}

function renderUpgrade(version) {
  const major = /^\d+\.0\.0$/.test(version)
    ? `This is a new major version: read [what it asks of you](${UPGRADE_GUIDE}#find-the-notes-for-your-version) first, and upgrade one major version at a time.\n\n`
    : "";

  return (
    `## ⬆️ Upgrade\n\n${major}Back up first, then follow the [upgrade guide](${UPGRADE_GUIDE}). ` +
    `On Docker Compose, run \`npm run update\` on the \`release\` branch. ` +
    `On Kubernetes, \`helm upgrade\` to version \`${version}\` of the chart.`
  );
}

/*
 * What the infrastructure agent was built with, so anyone can build this tag
 * again the same way and get the same bytes (#11464); nothing without it.
 */
function renderToolchain(toolchain) {
  return toolchain
    ? `**Built with:** ${toolchain}. The infrastructure agent's archives, packages and SBOMs, built from this tag with them, are the same bytes.`
    : "";
}

/*
 * The datastores a release runs, where each kind of install names its image.
 * Whether an upgrade can be rolled back on the same data, and which version
 * an external datastore has to run, turn on these, and a bumped image under
 * Maintenance said neither (#12892). A datastore's older name comes after
 * its own: the cache was Redis until 13.0.0.
 */
const DATASTORE_FILES = {
  compose: "docker-compose.base.yml",
  chart: "HelmChart/Public/oneuptime/values.yaml",
};

const DATASTORE_IMAGES = [
  {
    datastore: "ClickHouse",
    install: "Docker Compose",
    file: "compose",
    paths: [["services", "clickhouse", "image"]],
  },
  {
    datastore: "ClickHouse",
    install: "Helm",
    file: "chart",
    paths: [["clickhouse", "image"]],
  },
  {
    datastore: "ClickHouse",
    install: "Helm with the Altinity operator",
    file: "chart",
    paths: [["clickhouseOperator", "altinity", "image"]],
  },
  {
    datastore: "PostgreSQL",
    install: "Docker Compose",
    file: "compose",
    paths: [["services", "postgres", "image"]],
  },
  {
    datastore: "PostgreSQL",
    install: "Helm",
    file: "chart",
    paths: [["postgresql", "image"]],
  },
  {
    datastore: "PostgreSQL",
    install: "Helm with CloudNativePG",
    file: "chart",
    paths: [["postgresOperator", "cnpg", "imageName"]],
  },
  {
    datastore: "Valkey",
    install: "Docker Compose",
    file: "compose",
    paths: [
      ["services", "valkey", "image"],
      ["services", "redis", "image"],
    ],
  },
  {
    datastore: "Valkey",
    install: "Helm",
    file: "chart",
    paths: [
      ["valkey", "image"],
      ["redis", "image"],
    ],
  },
];

// A mapping's key, quoted or not, and what follows its colon.
const YAML_KEY =
  /^("(?:[^"\\]|\\.)*"|'(?:[^']|'')*'|[^\s#"'{}[\],&*!|>%@`:?-][^:#]*?)[ \t]*:(?:[ \t]+(.*))?$/;
const YAML_ITEM = /^-(?:[ \t]|$)/;

function yamlKeyName(key) {
  if (key.startsWith('"')) {
    try {
      return JSON.parse(key);
    } catch (_error) {
      return key;
    }
  }
  return key.startsWith("'") ? key.slice(1, -1).replace(/''/g, "'") : key;
}

// What follows a key's colon: text, a mapping on the lines below, or neither.
function readYamlScalar(text) {
  // An anchor names what follows it, and changes nothing in it.
  const value = text.replace(/^&\S+[ \t]*/, "");

  if (value === "" || value.startsWith("#")) {
    return { below: true };
  }
  if (value.startsWith('"')) {
    const quoted = /^("(?:[^"\\]|\\.)*")[ \t]*(?:#.*)?$/.exec(value);
    try {
      return quoted ? { text: JSON.parse(quoted[1]) } : {};
    } catch (_error) {
      // An escape YAML has and JSON has not.
      return {};
    }
  }
  if (value.startsWith("'")) {
    const quoted = /^'((?:[^']|'')*)'[ \t]*(?:#.*)?$/.exec(value);
    return quoted ? { text: quoted[1].replace(/''/g, "'") } : {};
  }
  // A block of text, an alias, a tag, or a list or mapping on one line.
  if (/^[|>*![{]/.test(value)) {
    return {};
  }
  return { text: value.replace(/[ \t]+#.*$/, "") };
}

/*
 * The values of a YAML file's mappings that are written on one line, read
 * as js-yaml reads them, with their quotes and comments taken off: enough to
 * find an image in the compose file and the chart's values. The release job
 * runs this script with no packages installed, so it cannot load js-yaml.
 * What this does not read, it leaves out rather than reads wrong: a list, a
 * value on more lines than one, an alias, and what a merge key (<<) brings.
 */
function readYamlValues(text) {
  const root = Object.create(null);
  // The keys the next line can be under, the innermost last. A key whose
  // value is below it has no mapping until a key under it is read.
  const open = [{ indent: -1, node: root }];
  // Lines deeper than this indent are left out, and at it a list's items.
  let leftOut = null;
  // The value read last, which a deeper line that is no key would continue.
  let last = null;

  const leaveOut = (owner, key, indent, isList) => {
    delete owner[key];
    leftOut = { indent, isList };
    last = null;
  };

  for (const line of text.split(/\r?\n/)) {
    const indent = line.search(/\S/);
    const content = line.slice(Math.max(indent, 0)).trimEnd();
    if (indent < 0 || content.startsWith("#")) {
      continue;
    }

    if (leftOut) {
      if (
        indent > leftOut.indent ||
        (leftOut.isList && indent === leftOut.indent && YAML_ITEM.test(content))
      ) {
        continue;
      }
      leftOut = null;
    }

    if (YAML_ITEM.test(content)) {
      // The list is the value of the key it is under, or beside.
      while (open.length > 1 && open[open.length - 1].indent > indent) {
        open.pop();
      }
      const list = open[open.length - 1];
      if (list.node === null) {
        open.pop();
        leaveOut(list.owner, list.key, indent, true);
      } else {
        leftOut = { indent, isList: true };
        last = null;
      }
      continue;
    }

    const key = YAML_KEY.exec(content);
    if (!key) {
      // No key: the value above goes on over more lines than one.
      const above = open[open.length - 1];
      if (last && indent > last.indent) {
        leaveOut(last.owner, last.key, last.indent, false);
      } else if (above.node === null && indent > above.indent) {
        open.pop();
        leaveOut(above.owner, above.key, above.indent, false);
      }
      last = null;
      continue;
    }

    while (open.length > 1 && open[open.length - 1].indent >= indent) {
      open.pop();
    }
    const parent = open[open.length - 1];
    if (parent.node === null) {
      parent.node = Object.create(null);
      parent.owner[parent.key] = parent.node;
    }

    const name = yamlKeyName(key[1]);
    const value = readYamlScalar(key[2] || "");
    last = null;

    if (value.below) {
      parent.node[name] = null;
      open.push({ indent, owner: parent.node, key: name, node: null });
    } else if ("text" in value) {
      parent.node[name] = value.text;
      last = { owner: parent.node, key: name, indent };
    } else {
      leaveOut(parent.node, name, indent, false);
    }
  }

  return root;
}

// What the compose files write in front of an image's name since #12978:
// IMAGE_REGISTRY's registry, or nothing. The image is the same either way.
const COMPOSE_REGISTRY_PREFIX = "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}";

/*
 * A compose file's image as an install that sets none of the variables in
 * it runs it: ${NAME:-default} and ${NAME-default} are their default, and
 * ${NAME} nothing. docker-compose.base.yml's postgres:${POSTGRES_VERSION:-15}
 * is postgres:15, what every install made before POSTGRES_VERSION runs: a
 * new install's config.env names its own (#12893).
 */
function withComposeDefaults(text) {
  return text.replace(
    /\$\{[A-Za-z_][A-Za-z0-9_]*(?::?-([^}]*))?\}/g,
    (_whole, fallback) => {
      return fallback || "";
    },
  );
}

// An image as a compose file or the chart names it, else null.
function imageAt(values, keys) {
  const found = keys.reduce((node, key) => {
    return node && typeof node === "object" ? node[key] : undefined;
  }, values);

  if (typeof found === "string") {
    // Without the registry in front first: its ${...} is no default.
    return (
      withComposeDefaults(found.split(COMPOSE_REGISTRY_PREFIX).join("")) || null
    );
  }
  // The chart names the repository and the tag apart; its templates join them.
  if (found && typeof found === "object" && found.repository) {
    return found.tag ? `${found.repository}:${found.tag}` : found.repository;
  }
  return null;
}

// The image of each of DATASTORE_IMAGES in the text of DATASTORE_FILES.
function datastoreImagesIn(files) {
  const values = {};
  for (const [file, text] of Object.entries(files)) {
    values[file] = readYamlValues(text);
  }

  return DATASTORE_IMAGES.map((image) => {
    for (const keys of image.paths) {
      const found = imageAt(values[image.file], keys);
      if (found) {
        return found;
      }
    }
    return null;
  });
}

// "registry:5000/repository:tag@digest"; with neither, Docker pulls latest.
function partsOfImage(image) {
  const [named, digest] = image.split("@");
  const colon = named.lastIndexOf(":");
  if (colon > named.lastIndexOf("/")) {
    return {
      repository: named.slice(0, colon),
      tag: named.slice(colon + 1),
      digest,
    };
  }
  return { repository: named, tag: digest ? "" : "latest", digest };
}

function versionOfImage(parts) {
  return parts.digest ? `${parts.tag}@${parts.digest}` : parts.tag;
}

function sameImage(left, right) {
  if (!left || !right) {
    return left === right;
  }
  const [one, other] = [partsOfImage(left), partsOfImage(right)];
  return (
    one.repository === other.repository &&
    versionOfImage(one) === versionOfImage(other)
  );
}

// The datastores whose image differs between two lists of datastoreImagesIn.
function datastoreMoves(before, after) {
  return DATASTORE_IMAGES.map((image, index) => {
    return {
      datastore: image.datastore,
      install: image.install,
      from: before[index],
      to: after[index],
    };
  }).filter((move) => {
    return !sameImage(move.from, move.to);
  });
}

function renderMove({ from, to }) {
  const code = (text) => {
    return `\`${text.replace(/`/g, "")}\``;
  };

  if (!from || !to) {
    return `${from ? code(from) : "none"} → ${to ? code(to) : "none"}`;
  }
  const [before, after] = [partsOfImage(from), partsOfImage(to)];
  return before.repository === after.repository
    ? `${code(versionOfImage(before))} → ${code(versionOfImage(after))}`
    : `${code(from)} → ${code(to)}`;
}

/*
 * Above the changes, as the first thing a reader of the release has to
 * know: a datastore on another version may not go back to the old one on
 * the same data. Nothing when none moved; when the images could not be
 * compared, that, since saying nothing would read as none moving.
 */
function renderDatastores(datastores, previous) {
  if (!datastores) {
    return "";
  }

  const heading = "## 🗄️ Datastore versions";
  if (datastores.failure) {
    const before = previous ? `those of ${previous}` : "the release before";
    return `${heading}\n\nThese notes could not compare this release's datastore images with ${before}, so they cannot say whether it moves ClickHouse, PostgreSQL or Valkey to another version. The [upgrade guide](${DATASTORE_GUIDE}) lists the releases that did.`;
  }
  if (datastores.moves.length === 0) {
    return "";
  }

  // A move that several kinds of install make is one line.
  const installsOfMove = new Map();
  for (const move of datastores.moves) {
    const line = `**${move.datastore}:** ${renderMove(move)}`;
    installsOfMove.set(line, [
      ...(installsOfMove.get(line) || []),
      move.install,
    ]);
  }
  const lines = [...installsOfMove].map(([line, installs]) => {
    return `- ${line} (${joinInWords(installs)})`;
  });

  return `${heading}\n\n${lines.join("\n")}\n\nThe [upgrade guide](${DATASTORE_GUIDE}) says what moving to another version changes, whether an upgrade across it can be rolled back on the same data, and which version an external datastore must run.`;
}

/*
 * Keeps the notes within what GitHub takes. Maintenance goes first, since
 * nobody reads it for what changed for them; only then are the changes cut,
 * and what closes the notes (the way to the full list) always stays.
 */
function assembleNotes({ changes, folded, closing }) {
  const join = (blocks) => {
    return blocks.filter(Boolean).join("\n\n");
  };

  const whole = join([...changes, folded, ...closing]);
  if (whole.length <= MAX_NOTES_LENGTH) {
    return whole;
  }

  const note =
    "_These notes are too long for GitHub. The full changelog below has the rest._";
  const shorter = join([...changes, note, ...closing]);
  if (shorter.length <= MAX_NOTES_LENGTH) {
    return shorter;
  }

  const end = join([note, ...closing]);
  const room = MAX_NOTES_LENGTH - end.length - 2;
  const start = join(changes).slice(0, room);
  return `${start.slice(0, start.lastIndexOf("\n"))}\n\n${end}`;
}

function renderNotes({
  version,
  previous,
  repository,
  entries,
  contributors,
  toolchain,
  datastores = null,
}) {
  const sectionsWithEntries = SECTIONS.map((section) => {
    return {
      section,
      entries: entries.filter((entry) => {
        return entry.section === section.key;
      }),
    };
  }).filter((group) => {
    return group.entries.length > 0;
  });

  const rendered = sectionsWithEntries.map((group) => {
    return { ...group, text: renderSection(group.section, group.entries) };
  });
  const textsOf = (groups) => {
    return groups.map((group) => {
      return group.text;
    });
  };

  return assembleNotes({
    changes: [
      renderSummary({ entries, previous, repository }),
      renderDatastores(datastores, previous),
      ...textsOf(
        rendered.filter((group) => {
          return !group.section.folded;
        }),
      ),
    ],
    folded: textsOf(
      rendered.filter((group) => {
        return group.section.folded;
      }),
    ).join("\n\n"),
    closing: [
      renderUpgrade(version),
      `**Full changelog:** https://github.com/${repository}/compare/${previous}...${version}`,
      contributors.length > 0
        ? `**Contributors:** ${contributors
            .map((login) => {
              return `@${login}`;
            })
            .join(", ")}`
        : "",
      renderToolchain(toolchain),
    ],
  });
}

// What a release gets when GitHub could not be read: never an empty page.
function renderFallbackNotes({ version, previous, repository, toolchain }) {
  const changes = previous
    ? `https://github.com/${repository}/compare/${previous}...${version}`
    : `https://github.com/${repository}/commits/${version}`;

  return [
    `**Full changelog:** ${changes}`,
    // Nothing was compared: saying nothing would read as nothing moving.
    renderDatastores({ moves: [], failure: "not read" }, previous),
    renderUpgrade(version),
    renderToolchain(toolchain),
  ]
    .filter(Boolean)
    .join("\n\n");
}

function sleepFor(milliseconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

function canSucceedLater(status) {
  // A 403 is how GitHub says a secondary rate limit, as well as no.
  return status === 403 || status === 408 || status === 429 || status >= 500;
}

/*
 * The two calls the notes need, each repeated on what is likely to pass by:
 * the draft job died on a 503 on 2026-08-17 with every image already pushed.
 * `api` is GitHub's REST API, https://api.github.com unless a caller names
 * another (the Terraform provider's notes take GITHUB_API_URL, which Actions
 * sets, and which its tests point at a stand-in).
 */
function createGitHub({ token, fetcher, sleep, api = GITHUB_API }) {
  const headers = {
    Accept: "application/vnd.github+json",
    Authorization: `Bearer ${token}`,
    "User-Agent": "OneUptime-Release-Notes",
    "X-GitHub-Api-Version": "2022-11-28",
  };

  async function send(url, init, readAnswer) {
    let failure = null;

    for (let attempt = 0; attempt <= RETRY_DELAYS_IN_MS.length; attempt += 1) {
      if (attempt > 0) {
        await sleep(RETRY_DELAYS_IN_MS[attempt - 1]);
      }

      try {
        const response = await fetcher(url, {
          ...init,
          headers,
          signal: AbortSignal.timeout(REQUEST_TIMEOUT_IN_MS),
        });

        if (response.ok) {
          return readAnswer(await response.json());
        }

        // The status goes with it, so a caller can tell "no such tag" (404).
        failure = Object.assign(
          new Error(
            `${url} answered ${response.status}: ${await response.text()}`,
          ),
          { status: response.status },
        );
        if (!canSucceedLater(response.status)) {
          throw Object.assign(failure, { permanent: true });
        }
      } catch (error) {
        if (error.permanent) {
          throw error;
        }
        failure = error;
      }
    }

    throw failure;
  }

  return {
    rest(route) {
      return send(`${api}${route}`, { method: "GET" }, (answer) => {
        return answer;
      });
    },

    graphql(query) {
      return send(
        `${api}/graphql`,
        { method: "POST", body: JSON.stringify({ query }) },
        (answer) => {
          // A commit GitHub cannot find is one line less. Anything else it
          // held back would read as commits that no pull request brought.
          const refused = (answer.errors || []).filter((error) => {
            return error.type !== "NOT_FOUND";
          });
          if (!answer.data || refused.length > 0) {
            throw new Error(
              `GraphQL answered ${JSON.stringify(answer.errors)}`,
            );
          }
          return answer.data;
        },
      );
    },
  };
}

// The commits the release `to` has and the release `from` did not.
async function listCommits(github, repository, from, to) {
  return await commitsShipped(repository, from, to, (path) => {
    return github.rest(path);
  });
}

function pullRequestsQuery(repository, shas) {
  const [owner, name] = repository.split("/");

  const commits = shas.map((sha, index) => {
    return `commit${index}: object(oid: "${sha}") {
      ... on Commit {
        associatedPullRequests(first: 5) {
          nodes {
            number
            title
            merged
            mergeCommit { oid }
            baseRefName
            author { __typename login }
            labels(first: 20) { nodes { name } }
          }
        }
      }
    }`;
  });

  return `query {
    repository(owner: "${owner}", name: "${name}") {
      ${commits.join("\n")}
    }
  }`;
}

/*
 * By commit rather than from "Merge pull request #N" in a subject: this reads
 * the same for a merge, a squash or a rebase, and a subject that mentions
 * another pull request names nothing here.
 */
async function findPullRequestsOfCommits(github, repository, commits) {
  const found = new Map();

  for (let start = 0; start < commits.length; start += COMMITS_PER_QUERY) {
    const shas = commits
      .slice(start, start + COMMITS_PER_QUERY)
      .map((commit) => {
        return commit.sha;
      });
    const data = await github.graphql(pullRequestsQuery(repository, shas));

    shas.forEach((sha, index) => {
      const commit = data.repository ? data.repository[`commit${index}`] : null;
      found.set(
        sha,
        commit && commit.associatedPullRequests
          ? commit.associatedPullRequests.nodes
          : [],
      );
    });
  }

  return found;
}

// A file as it was at a ref: GitHub sends it in base64, up to 1 MB.
async function readFileAtRef(github, repository, file, ref) {
  const answer = await github.rest(
    `/repos/${repository}/contents/${file}?ref=${encodeURIComponent(ref)}`,
  );
  if (
    !answer ||
    answer.encoding !== "base64" ||
    typeof answer.content !== "string"
  ) {
    throw new Error(`GitHub sent no content for ${file} at ${ref}`);
  }
  return Buffer.from(answer.content, "base64").toString("utf8");
}

async function datastoreImagesAtRef(github, repository, ref) {
  const files = {};
  for (const [name, file] of Object.entries(DATASTORE_FILES)) {
    files[name] = await readFileAtRef(github, repository, file, ref);
  }
  return datastoreImagesIn(files);
}

/*
 * The datastores whose image a release changes. A comparison that fails is
 * a failure the notes say, not one that holds the release's notes back: the
 * changes are still worth reading.
 */
async function compareDatastores(github, repository, from, to) {
  try {
    const before = await datastoreImagesAtRef(github, repository, from);
    const after = await datastoreImagesAtRef(github, repository, to);
    return { moves: datastoreMoves(before, after), failure: null };
  } catch (error) {
    return { moves: [], failure: error.message };
  }
}

async function findStartOfRange(github, repository, version) {
  const previous = findPreviousRelease(
    await github.rest(`/repos/${repository}/releases?per_page=100`),
    version,
  );

  if (!previous) {
    throw new Error(`No published release is older than ${version}`);
  }

  return previous;
}

async function generateReleaseNotes({
  github,
  repository,
  version,
  previous,
  to,
  toolchain,
}) {
  const commits = await listCommits(github, repository, previous, to);
  const changes = sortChanges(
    commits,
    await findPullRequestsOfCommits(github, repository, commits),
  );
  const datastores = await compareDatastores(github, repository, previous, to);
  if (datastores.failure) {
    console.log(
      `::warning title=Release notes::The notes of ${version} could not compare its datastore images with those of ${previous}, and say so. ${workflowCommandText(datastores.failure)}`,
    );
  }

  return renderNotes({
    version,
    previous,
    repository,
    entries: buildEntries(changes, repository),
    contributors: findContributors(changes),
    toolchain,
    datastores,
  });
}

// A workflow command is one line, and an answer from GitHub may be several.
function workflowCommandText(text) {
  return text.replace(/%/g, "%25").replace(/\r/g, "%0D").replace(/\n/g, "%0A");
}

function parseArguments(argumentList, environment = process.env) {
  const options = {
    version: null,
    from: null,
    to: environment.GITHUB_SHA || null,
    repository: environment.GITHUB_REPOSITORY || DEFAULT_REPOSITORY,
    output: null,
    toolchain: null,
    fallbackOnError: false,
  };
  const withValue = new Map([
    ["--version", "version"],
    ["--from", "from"],
    ["--to", "to"],
    ["--repo", "repository"],
    ["--output", "output"],
    ["--toolchain", "toolchain"],
  ]);

  for (let index = 0; index < argumentList.length; index += 1) {
    const argument = argumentList[index];
    if (argument === "--fallback-on-error") {
      options.fallbackOnError = true;
    } else if (withValue.has(argument) && index + 1 < argumentList.length) {
      index += 1;
      // An empty --toolchain is one left out: the release job passes it so
      // when the pins could not be read.
      options[withValue.get(argument)] =
        argument === "--toolchain"
          ? argumentList[index].trim() || null
          : argumentList[index];
    } else {
      throw new Error(`Unknown or incomplete option: ${argument}`);
    }
  }

  if (!/^[\w.-]+\/[\w.-]+$/.test(options.repository)) {
    throw new Error(`"${options.repository}" is not an owner/name repository`);
  }

  return options;
}

async function run(options, tools = {}) {
  const version =
    options.version || fs.readFileSync(VERSION_FILE, "utf8").trim();
  const github = createGitHub({
    token: tools.token,
    fetcher: tools.fetcher || fetch,
    sleep: tools.sleep || sleepFor,
  });
  const write =
    tools.write ||
    ((notes) => {
      if (options.output) {
        fs.writeFileSync(options.output, `${notes}\n`);
      } else {
        process.stdout.write(`${notes}\n`);
      }
    });

  // Kept apart so that a failure further on can still link to the comparison.
  let previous = options.from;

  try {
    if (!tools.token) {
      throw new Error("Set GH_TOKEN or GITHUB_TOKEN to read the repository");
    }

    previous =
      previous || (await findStartOfRange(github, options.repository, version));

    write(
      await generateReleaseNotes({
        github,
        repository: options.repository,
        version,
        previous,
        to: options.to || version,
        toolchain: options.toolchain,
      }),
    );
  } catch (error) {
    if (!options.fallbackOnError) {
      throw error;
    }

    console.log(
      `::warning title=Release notes::The notes of ${version} could not be written, so its release links to the changes instead. Write them again with Scripts/Release/GenerateReleaseNotes.js. ${workflowCommandText(error.message)}`,
    );
    write(
      renderFallbackNotes({
        version,
        previous,
        repository: options.repository,
        toolchain: options.toolchain,
      }),
    );
  }
}

async function main() {
  await run(parseArguments(process.argv.slice(2)), {
    token: process.env.GH_TOKEN || process.env.GITHUB_TOKEN,
  });
}

if (require.main === module) {
  main().catch((error) => {
    console.error(`GenerateReleaseNotes: ${error.message}`);
    process.exit(1);
  });
}

/*
 * The Terraform provider's notes (Scripts/TerraformProvider/
 * GenerateReleaseNotes.js) list the changes of OneUptime's that are the
 * provider's, read and sorted as these are, so they use the same parts.
 */
module.exports = {
  DATASTORE_FILES,
  DATASTORE_GUIDE,
  DATASTORE_IMAGES,
  MAX_NOTES_LENGTH,
  SECTIONS,
  assembleNotes,
  areaName,
  buildEntries,
  compareVersions,
  createGitHub,
  datastoreImagesIn,
  datastoreMoves,
  escapeMarkdown,
  findContributors,
  findPreviousRelease,
  findPullRequestsOfCommits,
  findStartOfRange,
  listCommits,
  parseArguments,
  parseTitle,
  parseVersion,
  partsOfArea,
  readYamlValues,
  renderEntries,
  renderFallbackNotes,
  renderNotes,
  run,
  sleepFor,
  sortChanges,
  startSentence,
};
