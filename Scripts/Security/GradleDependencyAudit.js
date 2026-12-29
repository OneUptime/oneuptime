"use strict";

/**
 * Audits Android / Gradle runtime dependencies by converting Gradle's resolved
 * dependency tree (`./gradlew :app:dependencies --configuration
 * releaseRuntimeClasspath --console=plain`) into a CycloneDX 1.5 JSON SBOM
 * and gating on Grype's JSON report.
 *
 * Two commands:
 *
 *   sbom  --input <dependencies.txt> --output <sbom.cdx.json> [--name android-agent]
 *         Parses Gradle's resolved dependency tree into Maven PURLs and writes
 *         a CycloneDX 1.5 JSON SBOM for Grype to scan.
 *
 *   gate  --report <report.grype.json> [--exceptions <file>] [--fail-on high]
 *         [--today YYYY-MM-DD]
 *         Fails only on fixable Critical, High, or CISA Known Exploited (KEV)
 *         vulnerabilities not accepted by a valid, non-expired entry in
 *         Scripts/Security/gradle-vuln-exceptions.json. Unfixable findings
 *         never fail the gate.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const DEFAULT_REPOSITORY = "OneUptime/oneuptime";
const EXCEPTIONS_FILE = "Scripts/Security/gradle-vuln-exceptions.json";
const MAX_EXCEPTION_DAYS = 90;
const SEVERITIES = [
  "unknown",
  "negligible",
  "low",
  "medium",
  "high",
  "critical",
];
const ID_PATTERN = /^[A-Za-z][A-Za-z0-9._:-]{2,80}$/;
const EXCEPTION_KEYS = ["ids", "package", "expires", "reason", "issue"];
const TREE_BRANCH = /^[|+\\\s-]*[+\\]---\s+(.+)$/;
const MAVEN_COORDINATE = /^([A-Za-z0-9_.-]+):([A-Za-z0-9_.-]+)(?::(.+))?$/;
const RESOLVED_VERSION = /^[A-Za-z0-9][A-Za-z0-9._+-]*$/;

function hasOwn(object, key) {
  return Object.prototype.hasOwnProperty.call(object, key);
}

function unique(values) {
  return [...new Set(values)];
}

function compareText(left, right) {
  if (left < right) {
    return -1;
  }
  return left > right ? 1 : 0;
}

function rank(severity) {
  return Math.max(0, SEVERITIES.indexOf(String(severity || "").toLowerCase()));
}

function severityName(severity) {
  const name = SEVERITIES[rank(severity)];
  return name.charAt(0).toUpperCase() + name.slice(1);
}

function todayUtc() {
  return new Date().toISOString().slice(0, 10);
}

function isDay(value) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(String(value || ""))) {
    return false;
  }
  const date = new Date(`${value}T00:00:00Z`);
  return (
    !Number.isNaN(date.getTime()) && date.toISOString().slice(0, 10) === value
  );
}

function addDays(day, days) {
  const date = new Date(`${day}T00:00:00Z`);
  date.setUTCDate(date.getUTCDate() + days);
  return date.toISOString().slice(0, 10);
}

function code(value) {
  const text = String(value === undefined || value === null ? "" : value)
    .replace(/[\r\n`|]+/g, " ")
    .trim()
    .slice(0, 200);
  return text ? `\`${text}\`` : "";
}

function advisoryUrl(id) {
  if (/^CVE-\d{4}-\d{4,}$/.test(id)) {
    return `https://nvd.nist.gov/vuln/detail/${id}`;
  }
  if (/^GHSA(-[23456789cfghjmpqrvwx]{4}){3}$/.test(id)) {
    return `https://github.com/advisories/${id}`;
  }
  return null;
}

function vulnerabilityLink(id) {
  const url = advisoryUrl(id);
  return url ? `[${id}](${url})` : code(id);
}

/*
 * Parses a single Gradle dependency tree node (after `+--- ` or `\--- `).
 * Returns `{ group, artifact, version }` or null for project references,
 * BOM/platform constraints `(c)`, or unresolved `(n)` entries.
 */
function parseGradleNode(rawNode) {
  let text = String(rawNode || "").trim();
  if (!text || /^project\s+:/.test(text)) {
    return null;
  }

  // Skip constraint-only entries `(c)` and unresolved entries `(n)`.
  if (/\s+\((c|n)\)\s*$/.test(text)) {
    return null;
  }

  // Strip trailing `(*)` (already-expanded subtree) and `FAILED` markers.
  text = text.replace(/\s+\(\*\)\s*$/, "").trim();
  if (/\s+FAILED$/.test(text)) {
    return null;
  }

  // Handle version or capability resolution arrows:
  //   group:artifact:1.0 -> 2.0
  //   group:artifact:{strictly 2.0} -> 2.0
  //   group:artifact -> 2.0
  //   old.group:old-art:1.0 -> new.group:new-art:2.0
  const arrowIndex = text.indexOf(" -> ");
  if (arrowIndex !== -1) {
    const left = text.slice(0, arrowIndex).trim();
    const right = text.slice(arrowIndex + 4).trim();
    const rightCoord = MAVEN_COORDINATE.exec(right);
    if (rightCoord && rightCoord[3] && RESOLVED_VERSION.test(rightCoord[3])) {
      return {
        group: rightCoord[1],
        artifact: rightCoord[2],
        version: rightCoord[3],
      };
    }
    const leftCoord = MAVEN_COORDINATE.exec(left);
    if (leftCoord && RESOLVED_VERSION.test(right)) {
      return {
        group: leftCoord[1],
        artifact: leftCoord[2],
        version: right,
      };
    }
    return null;
  }

  const coord = MAVEN_COORDINATE.exec(text);
  if (!coord || !coord[3] || !RESOLVED_VERSION.test(coord[3])) {
    return null;
  }

  return {
    group: coord[1],
    artifact: coord[2],
    version: coord[3],
  };
}

function parseGradleDependencies(text) {
  const byKey = new Map();

  for (const line of String(text || "").split(/\r?\n/)) {
    const match = TREE_BRANCH.exec(line);
    if (!match) {
      continue;
    }
    const parsed = parseGradleNode(match[1]);
    if (!parsed) {
      continue;
    }
    const key = `${parsed.group}:${parsed.artifact}:${parsed.version}`;
    if (!byKey.has(key)) {
      byKey.set(key, parsed);
    }
  }

  return [...byKey.values()].sort((left, right) => {
    return (
      compareText(left.group, right.group) ||
      compareText(left.artifact, right.artifact) ||
      compareText(left.version, right.version)
    );
  });
}

function toCycloneDx(dependencies, { name = "android-agent" } = {}) {
  if (!Array.isArray(dependencies) || dependencies.length === 0) {
    throw new Error(
      `No resolved Maven dependencies found for ${name}; refusing to emit an empty SBOM.`,
    );
  }

  return {
    bomFormat: "CycloneDX",
    specVersion: "1.5",
    version: 1,
    metadata: {
      component: {
        type: "application",
        name,
      },
    },
    components: dependencies.map(({ group, artifact, version }) => {
      const purl = `pkg:maven/${encodeURIComponent(group)}/${encodeURIComponent(artifact)}@${encodeURIComponent(version)}`;
      return {
        type: "library",
        group,
        name: artifact,
        version,
        purl,
        "bom-ref": purl,
      };
    }),
  };
}

function findingsOf(report, failOn = "high") {
  const merged = new Map();

  for (const match of (report && report.matches) || []) {
    const vulnerability = match.vulnerability || {};
    const artifact = match.artifact || {};
    const fix = vulnerability.fix || {};
    const fixVersions = (fix.versions || []).map(String).filter(Boolean);
    const fixed = fix.state === "fixed" && fixVersions.length > 0;
    const severity = SEVERITIES[rank(vulnerability.severity)];
    const exploited = (vulnerability.knownExploited || [])
      .map((entry) => {
        const added = String((entry && entry.dateAdded) || "");
        return /^\d{4}-\d{2}-\d{2}$/.test(added) ? added : "";
      })
      .sort(compareText);
    const knownExploited = exploited.length > 0 ? exploited[0] : null;

    if (!fixed) {
      continue;
    }
    if (rank(severity) < rank(failOn) && knownExploited === null) {
      continue;
    }

    const id = String(vulnerability.id || "");
    const aliases = unique(
      (match.relatedVulnerabilities || [])
        .map((related) => {
          return String((related && related.id) || "");
        })
        .filter((alias) => {
          return alias && alias !== id;
        }),
    );
    const pkgName = String(artifact.name || "");
    const purl = String(artifact.purl || "");
    const purlMatch = /^pkg:maven\/([^/]+)\/([^@]+)@/.exec(purl);
    const coordinate = purlMatch
      ? `${decodeURIComponent(purlMatch[1])}:${decodeURIComponent(purlMatch[2])}`
      : pkgName;
    const version = String(artifact.version || "");
    const key = [id, coordinate, version].join("\u0000");

    if (!merged.has(key)) {
      merged.set(key, {
        id,
        aliases,
        severity,
        knownExploited,
        fixed,
        fixVersions,
        package: pkgName,
        coordinate,
        version,
      });
    }
  }

  return [...merged.values()].sort((left, right) => {
    const leftKev = left.knownExploited !== null ? 0 : 1;
    const rightKev = right.knownExploited !== null ? 0 : 1;
    return (
      leftKev - rightKev ||
      rank(right.severity) - rank(left.severity) ||
      compareText(left.id, right.id) ||
      compareText(left.coordinate, right.coordinate)
    );
  });
}

function readExceptions(
  raw,
  { today, repository = DEFAULT_REPOSITORY, source = EXCEPTIONS_FILE },
) {
  const exceptions = [];
  const errors = [];

  if (
    !raw ||
    typeof raw !== "object" ||
    Array.isArray(raw) ||
    !Array.isArray(raw.exceptions)
  ) {
    return {
      exceptions,
      errors: [`${source} must be an object with an "exceptions" list.`],
    };
  }

  const latestExpiry = addDays(today, MAX_EXCEPTION_DAYS);
  const issuePrefix = `https://github.com/${repository}/issues/`;

  raw.exceptions.forEach((entry, index) => {
    const label = `${source} entry ${index + 1}`;
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      errors.push(`${label} must be an object.`);
      return;
    }

    const unknownKeys = Object.keys(entry).filter((key) => {
      return !EXCEPTION_KEYS.includes(key);
    });
    if (unknownKeys.length > 0) {
      errors.push(`${label} has unknown key(s): ${unknownKeys.join(", ")}.`);
      return;
    }

    const ids = Array.isArray(entry.ids)
      ? unique(
          entry.ids.map((id) => {
            return String(id || "").trim();
          }),
        )
      : [];
    if (
      ids.length === 0 ||
      ids.some((id) => {
        return !ID_PATTERN.test(id);
      })
    ) {
      errors.push(`${label} needs "ids" with one or more vulnerability IDs.`);
      return;
    }

    const pkg = String(entry.package || "").trim();
    if (!pkg) {
      errors.push(`${label} needs "package".`);
      return;
    }

    const reason = String(entry.reason || "").trim();
    if (!reason) {
      errors.push(`${label} needs "reason".`);
      return;
    }

    const expires = String(entry.expires || "").trim();
    if (!isDay(expires)) {
      errors.push(`${label} needs "expires" as YYYY-MM-DD.`);
      return;
    }
    if (expires > latestExpiry) {
      errors.push(
        `${label} expires on ${expires}, more than ${MAX_EXCEPTION_DAYS} days away (${latestExpiry} at the latest).`,
      );
      return;
    }

    let issue = "";
    if (entry.issue !== undefined) {
      issue = String(entry.issue || "").trim();
      if (
        !issue.startsWith(issuePrefix) ||
        !/^\d+$/.test(issue.slice(issuePrefix.length))
      ) {
        errors.push(
          `${label} has "issue" that is not an issue of ${repository}.`,
        );
        return;
      }
    }

    exceptions.push({
      index: index + 1,
      ids,
      package: pkg,
      expires,
      reason,
      issue,
    });
  });

  return { exceptions, errors };
}

function readExceptionsFile(file, options) {
  let raw;
  try {
    raw = JSON.parse(fs.readFileSync(file, "utf8"));
  } catch (error) {
    return {
      exceptions: [],
      errors: [`${options.source || file} cannot be read: ${error.message}`],
    };
  }
  return readExceptions(raw, options);
}

function matchesException(finding, exception) {
  const pkgMatch =
    exception.package === finding.package ||
    exception.package === finding.coordinate;
  if (!pkgMatch) {
    return false;
  }
  const findingIds = new Set(
    [finding.id, ...finding.aliases].map((id) => {
      return id.toUpperCase();
    }),
  );
  return exception.ids.some((id) => {
    return findingIds.has(id.toUpperCase());
  });
}

function evaluateGate({
  report,
  exceptions,
  exceptionErrors = [],
  today,
  failOn = "high",
}) {
  const actionable = findingsOf(report, failOn);
  const failing = [];
  const accepted = [];
  const expired = [];

  for (const finding of actionable) {
    const matched = exceptions.filter((exception) => {
      return matchesException(finding, exception);
    });
    const active = matched.find((exception) => {
      return exception.expires >= today;
    });
    if (active) {
      accepted.push({ ...finding, exception: active });
      continue;
    }
    const lapsed = matched[0] || null;
    if (lapsed) {
      expired.push({ ...finding, expiredException: lapsed });
    }
    failing.push({ ...finding, expiredException: lapsed });
  }

  return {
    failing,
    accepted,
    expired,
    errors: [...exceptionErrors],
    passed: exceptionErrors.length === 0 && failing.length === 0,
  };
}

function renderGate(result, { failOn = "high", today = todayUtc() } = {}) {
  const lines = ["## Android Gradle vulnerability gate", ""];

  if (result.errors.length > 0) {
    lines.push(
      "❌ Cannot evaluate Gradle vulnerabilities until these exception errors are fixed:",
      "",
      ...result.errors.map((error) => {
        return `- ${error}`;
      }),
      "",
    );
  }

  if (result.failing.length === 0 && result.errors.length === 0) {
    lines.push(
      `✅ No Android Gradle runtime dependency has a fixable ${failOn} or more severe, or known exploited, vulnerability.`,
      "",
    );
  } else if (result.failing.length > 0) {
    lines.push(
      `❌ Found ${result.failing.length} fixable Gradle ${result.failing.length === 1 ? "vulnerability" : "vulnerabilities"} (${failOn} or more severe, or known exploited):`,
      "",
      "| Vulnerability | Severity | Artifact | Installed | Fixed in |",
      "| --- | --- | --- | --- | --- |",
      ...result.failing.map((item) => {
        const sev =
          item.knownExploited !== null
            ? `${severityName(item.severity)}, known exploited`
            : severityName(item.severity);
        return `| ${vulnerabilityLink(item.id)} | ${sev} | ${code(item.coordinate)} | ${code(item.version)} | ${item.fixVersions.map(code).join(", ")} |`;
      }),
      "",
    );
    for (const item of result.expired) {
      lines.push(
        `- Entry ${item.expiredException.index} of ${code(EXCEPTIONS_FILE)} (${code(item.expiredException.package)}) expired on ${item.expiredException.expires}.`,
      );
    }
    if (result.expired.length > 0) {
      lines.push("");
    }
    lines.push(
      `Upgrade the dependency version in ${code("agents/AndroidAgent/gradle/libs.versions.toml")}, or add a time-bounded exception (at most ${MAX_EXCEPTION_DAYS} days) in ${code(EXCEPTIONS_FILE)} when no upstream release fixes it yet.`,
      "",
    );
  }

  if (result.accepted.length > 0) {
    lines.push(
      `<details><summary>${result.accepted.length} fixable finding(s) accepted until a date by ${code(EXCEPTIONS_FILE)}</summary>`,
      "",
      "| Vulnerability | Artifact | Until | Tracked in |",
      "| --- | --- | --- | --- |",
      ...result.accepted.map((item) => {
        return `| ${vulnerabilityLink(item.id)} | ${code(item.coordinate)} | ${item.exception.expires} | ${item.exception.issue || ""} |`;
      }),
      "",
      "</details>",
      "",
    );
  }

  lines.push(`Checked on ${today}.`);
  return lines.join("\n");
}

function parseArgs(argv) {
  const [command, ...rest] = argv;
  if (!["sbom", "gate"].includes(command)) {
    throw new Error("Usage: GradleDependencyAudit.js <sbom|gate> [options]");
  }
  const flags = {
    "--input": "input",
    "--output": "output",
    "--name": "name",
    "--report": "report",
    "--exceptions": "exceptions",
    "--fail-on": "failOn",
    "--today": "today",
    "--repository": "repository",
  };
  const options = { command };
  for (let index = 0; index < rest.length; index += 1) {
    const flag = rest[index];
    if (hasOwn(flags, flag) && rest[index + 1] !== undefined) {
      options[flags[flag]] = rest[index + 1];
      index += 1;
    } else {
      throw new Error(`Unknown or incomplete argument: ${flag}`);
    }
  }
  if (command === "sbom" && (!options.input || !options.output)) {
    throw new Error("sbom requires --input and --output");
  }
  if (command === "gate" && !options.report) {
    throw new Error("gate requires --report");
  }
  if (options.failOn && !SEVERITIES.includes(options.failOn)) {
    throw new Error(`--fail-on must be one of ${SEVERITIES.join(", ")}`);
  }
  if (options.today && !isDay(options.today)) {
    throw new Error("--today must be a YYYY-MM-DD date");
  }
  return options;
}

function main(argv, { env = process.env, out = process.stdout } = {}) {
  const options = parseArgs(argv);

  if (options.command === "sbom") {
    const text = fs.readFileSync(options.input, "utf8");
    const dependencies = parseGradleDependencies(text);
    const bom = toCycloneDx(dependencies, {
      name: options.name || "android-agent",
    });
    fs.mkdirSync(path.dirname(path.resolve(options.output)), {
      recursive: true,
    });
    fs.writeFileSync(options.output, `${JSON.stringify(bom, null, 2)}\n`);
    out.write(
      `Wrote ${dependencies.length} resolved Gradle dependencies to ${options.output}\n`,
    );
    return 0;
  }

  const today = options.today || todayUtc();
  const failOn = options.failOn || "high";
  const repository =
    options.repository ||
    env.GH_REPO ||
    env.GITHUB_REPOSITORY ||
    DEFAULT_REPOSITORY;
  const report = JSON.parse(fs.readFileSync(options.report, "utf8"));
  const exceptionsFile =
    options.exceptions || path.join(REPO_ROOT, EXCEPTIONS_FILE);
  const { exceptions, errors } = readExceptionsFile(exceptionsFile, {
    today,
    repository,
    source: options.exceptions || EXCEPTIONS_FILE,
  });

  const result = evaluateGate({
    report,
    exceptions,
    exceptionErrors: errors,
    today,
    failOn,
  });
  const summary = renderGate(result, { failOn, today });
  out.write(`${summary}\n`);
  if (env.GITHUB_STEP_SUMMARY) {
    fs.appendFileSync(env.GITHUB_STEP_SUMMARY, `${summary}\n`);
  }
  return result.passed ? 0 : 1;
}

module.exports = {
  EXCEPTIONS_FILE,
  MAX_EXCEPTION_DAYS,
  evaluateGate,
  findingsOf,
  main,
  parseArgs,
  parseGradleDependencies,
  parseGradleNode,
  readExceptions,
  renderGate,
  toCycloneDx,
};

if (require.main === module) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 2;
  }
}
