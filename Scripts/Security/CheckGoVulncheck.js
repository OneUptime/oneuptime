"use strict";

/**
 * Evaluates `govulncheck -format json ./...` output and fails only on
 * reachable (called) vulnerabilities that have a known fixed version and are
 * not accepted by a valid, non-expired entry in
 * Scripts/Security/go-vuln-exceptions.json.
 *
 * Unfixable findings (empty fixed_version) and uncalled module/package-only
 * findings are reported in the summary without failing the gate.
 *
 * Usage:
 *   node Scripts/Security/CheckGoVulncheck.js \
 *     --input govulncheck.json \
 *     [--exceptions Scripts/Security/go-vuln-exceptions.json] \
 *     [--today YYYY-MM-DD]
 *
 * Exit codes:
 *   0  No unexcepted fixable reachable vulnerabilities
 *   1  One or more unexcepted fixable reachable vulnerabilities, or invalid/expired exceptions
 *   2  Usage error or malformed/empty govulncheck JSON stream
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const DEFAULT_REPOSITORY = "OneUptime/oneuptime";
const EXCEPTIONS_FILE = "Scripts/Security/go-vuln-exceptions.json";
const MAX_EXCEPTION_DAYS = 90;
const ID_PATTERN = /^[A-Za-z][A-Za-z0-9._:-]{2,80}$/;
const EXCEPTION_KEYS = ["ids", "module", "expires", "reason", "issue"];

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
  if (/^GO-\d{4}-\d{4,}$/.test(id)) {
    return `https://pkg.go.dev/vuln/${id}`;
  }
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
 * govulncheck -format json writes a stream of pretty-printed JSON objects
 * concatenated back to back (each with a top-level key such as config, sbom,
 * progress, osv, or finding). Parse each top-level object while respecting
 * JSON string escapes.
 */
function parseJsonStream(text) {
  const objects = [];
  const source = String(text || "");
  const length = source.length;
  let index = 0;

  while (index < length) {
    while (index < length && /\s/.test(source[index])) {
      index += 1;
    }
    if (index >= length) {
      break;
    }
    if (source[index] !== "{") {
      throw new Error(
        `Unexpected token '${source[index]}' at offset ${index} in govulncheck JSON stream.`,
      );
    }
    const start = index;
    let depth = 0;
    let inString = false;
    let escaped = false;

    while (index < length) {
      const ch = source[index];
      index += 1;
      if (inString) {
        if (escaped) {
          escaped = false;
        } else if (ch === "\\") {
          escaped = true;
        } else if (ch === '"') {
          inString = false;
        }
        continue;
      }
      if (ch === '"') {
        inString = true;
      } else if (ch === "{") {
        depth += 1;
      } else if (ch === "}") {
        depth -= 1;
        if (depth === 0) {
          break;
        }
      }
    }

    if (depth !== 0) {
      throw new Error("Truncated JSON object in govulncheck output.");
    }
    objects.push(JSON.parse(source.slice(start, index)));
  }

  return objects;
}

function frameSymbol(frame) {
  if (!frame || !frame.function) {
    return "";
  }
  const fn = frame.receiver
    ? `${frame.receiver}.${frame.function}`
    : frame.function;
  return frame.package ? `${frame.package}.${fn}` : fn;
}

/*
 * Extracts structured findings from a parsed govulncheck JSON object stream.
 *
 * In govulncheck's Finding.Trace, Trace[0] is the vulnerable module/package/
 * symbol and Trace[Trace.length - 1] is the caller/entry point. Under default
 * symbol-level scanning, a finding with non-empty Trace[0].function is
 * reachable (called); one without a function is imported/required only.
 */
function parseFindings(objects) {
  const hasConfig = objects.some((entry) => {
    return Boolean(entry && entry.config);
  });
  if (!hasConfig) {
    throw new Error(
      "govulncheck output contains no config message; the scan did not complete.",
    );
  }

  let scanLevel = "symbol";
  let goVersion = "";
  const osvById = new Map();
  const rawFindings = [];

  for (const entry of objects) {
    if (!entry || typeof entry !== "object") {
      continue;
    }
    if (entry.config) {
      if (entry.config.scan_level) {
        scanLevel = String(entry.config.scan_level);
      }
      if (entry.config.go_version) {
        goVersion = String(entry.config.go_version);
      }
    }
    if (entry.sbom && entry.sbom.go_version && !goVersion) {
      goVersion = String(entry.sbom.go_version);
    }
    if (entry.osv && entry.osv.id) {
      osvById.set(String(entry.osv.id), entry.osv);
    }
    if (entry.finding && entry.finding.osv) {
      rawFindings.push(entry.finding);
    }
  }

  const reachableFixable = new Map();
  const reachableUnfixable = new Map();
  const uncalledIds = new Set();

  for (const finding of rawFindings) {
    const id = String(finding.osv || "").trim();
    if (!id) {
      continue;
    }
    const trace = Array.isArray(finding.trace) ? finding.trace : [];
    const leaf = trace[0] || {};
    const caller = trace.length > 1 ? trace[trace.length - 1] : null;
    const called =
      scanLevel === "symbol" ? Boolean(leaf.function) : trace.length > 0;

    if (!called) {
      uncalledIds.add(id);
      continue;
    }

    const fixedVersion = String(finding.fixed_version || "").trim();
    const osv = osvById.get(id) || {};
    const aliases = unique(
      (Array.isArray(osv.aliases) ? osv.aliases : [])
        .map(String)
        .filter((alias) => {
          return alias && alias !== id;
        }),
    );
    const mod = String(leaf.module || "").trim() || "unknown";
    const version = String(leaf.version || "").trim();
    const pkg = String(leaf.package || "").trim();
    const symbol = frameSymbol(leaf);
    const entryPoint = frameSymbol(caller);
    const key = [id, mod, version, fixedVersion].join("\u0000");
    const targetMap = fixedVersion ? reachableFixable : reachableUnfixable;

    if (!targetMap.has(key)) {
      targetMap.set(key, {
        id,
        aliases,
        summary: String(osv.summary || "").trim(),
        module: mod,
        version,
        fixed: Boolean(fixedVersion),
        fixedVersion,
        packages: [],
        symbols: [],
        callers: [],
      });
    }
    const record = targetMap.get(key);
    if (pkg) {
      record.packages = unique([...record.packages, pkg]).sort(compareText);
    }
    if (symbol) {
      record.symbols = unique([...record.symbols, symbol]).sort(compareText);
    }
    if (entryPoint) {
      record.callers = unique([...record.callers, entryPoint]).sort(
        compareText,
      );
    }
  }

  const reachableIds = new Set([
    ...[...reachableFixable.values()].map((item) => {
      return item.id;
    }),
    ...[...reachableUnfixable.values()].map((item) => {
      return item.id;
    }),
  ]);
  const uncalledOnlyIds = [...uncalledIds]
    .filter((id) => {
      return !reachableIds.has(id);
    })
    .sort(compareText);

  const byIdAndModule = (left, right) => {
    return (
      compareText(left.id, right.id) || compareText(left.module, right.module)
    );
  };

  return {
    scanLevel,
    goVersion,
    fixable: [...reachableFixable.values()].sort(byIdAndModule),
    unfixable: [...reachableUnfixable.values()].sort(byIdAndModule),
    uncalledOnlyIds,
  };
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

    const mod = String(entry.module || "").trim();
    if (!mod) {
      errors.push(`${label} needs "module".`);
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
      module: mod,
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
  if (exception.module !== finding.module) {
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

function evaluate({ parsed, exceptions, exceptionErrors = [], today }) {
  const failing = [];
  const accepted = [];
  const expired = [];

  for (const finding of parsed.fixable) {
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
    unfixable: parsed.unfixable,
    uncalledOnlyIds: parsed.uncalledOnlyIds,
    goVersion: parsed.goVersion,
    errors: [...exceptionErrors],
    passed: exceptionErrors.length === 0 && failing.length === 0,
  };
}

function renderSummary(result, { today = todayUtc() } = {}) {
  const lines = ["## Go vulnerability audit (govulncheck)", ""];

  if (result.errors.length > 0) {
    lines.push(
      "❌ Cannot evaluate Go vulnerabilities until these exception errors are fixed:",
      "",
      ...result.errors.map((error) => {
        return `- ${error}`;
      }),
      "",
    );
  }

  if (result.failing.length === 0 && result.errors.length === 0) {
    lines.push(
      `✅ No reachable fixable Go vulnerabilities found${result.goVersion ? ` (${code(result.goVersion)})` : ""}.`,
      "",
    );
  } else if (result.failing.length > 0) {
    lines.push(
      `❌ Found ${result.failing.length} reachable fixable Go ${result.failing.length === 1 ? "vulnerability" : "vulnerabilities"}:`,
      "",
      "| Advisory | Module | Installed | Fixed in | Symbol |",
      "| --- | --- | --- | --- | --- |",
      ...result.failing.map((item) => {
        const symbol = item.symbols[0] || item.packages[0] || "";
        return `| ${vulnerabilityLink(item.id)} | ${code(item.module)} | ${code(item.version)} | ${code(item.fixedVersion)} | ${code(symbol)} |`;
      }),
      "",
    );
    for (const item of result.expired) {
      lines.push(
        `- Entry ${item.expiredException.index} of ${code(EXCEPTIONS_FILE)} (${code(item.expiredException.module)}) expired on ${item.expiredException.expires}.`,
      );
    }
    if (result.expired.length > 0) {
      lines.push("");
    }
    lines.push(
      `Upgrade the module (or Go version in ${code(".github/actions/setup-release-toolchain/versions.env")} for ${code("stdlib")}), or add a time-bounded exception (at most ${MAX_EXCEPTION_DAYS} days) in ${code(EXCEPTIONS_FILE)} when no upstream release fixes it yet.`,
      "",
    );
  }

  if (result.accepted.length > 0) {
    lines.push(
      `<details><summary>${result.accepted.length} fixable finding(s) accepted until a date by ${code(EXCEPTIONS_FILE)}</summary>`,
      "",
      "| Advisory | Module | Until | Tracked in |",
      "| --- | --- | --- | --- |",
      ...result.accepted.map((item) => {
        return `| ${vulnerabilityLink(item.id)} | ${code(item.module)} | ${item.exception.expires} | ${item.exception.issue || ""} |`;
      }),
      "",
      "</details>",
      "",
    );
  }

  if (result.unfixable.length > 0) {
    lines.push(
      `ℹ️ Ignored ${result.unfixable.length} reachable finding(s) with no fixed version yet: ${result.unfixable.map((item) => code(item.id)).join(", ")}.`,
      "",
    );
  }

  if (result.uncalledOnlyIds.length > 0) {
    lines.push(
      `ℹ️ Ignored ${result.uncalledOnlyIds.length} uncalled module/package-only advisory ID(s).`,
      "",
    );
  }

  lines.push(`Checked on ${today}.`);
  return lines.join("\n");
}

function parseArgs(argv) {
  const options = {};
  const flags = {
    "--input": "input",
    "--exceptions": "exceptions",
    "--today": "today",
    "--repository": "repository",
  };
  for (let index = 0; index < argv.length; index += 1) {
    const flag = argv[index];
    if (hasOwn(flags, flag) && argv[index + 1] !== undefined) {
      options[flags[flag]] = argv[index + 1];
      index += 1;
    } else {
      throw new Error(`Unknown or incomplete argument: ${flag}`);
    }
  }
  if (!options.input) {
    throw new Error("Missing required argument: --input <govulncheck.json>");
  }
  if (options.today && !isDay(options.today)) {
    throw new Error("--today must be a YYYY-MM-DD date");
  }
  return options;
}

function main(argv, { env = process.env, out = process.stdout } = {}) {
  const options = parseArgs(argv);
  const today = options.today || todayUtc();
  const repository =
    options.repository ||
    env.GH_REPO ||
    env.GITHUB_REPOSITORY ||
    DEFAULT_REPOSITORY;

  const rawText = fs.readFileSync(options.input, "utf8");
  const objects = parseJsonStream(rawText);
  const parsed = parseFindings(objects);

  const exceptionsFile =
    options.exceptions || path.join(REPO_ROOT, EXCEPTIONS_FILE);
  const { exceptions, errors } = readExceptionsFile(exceptionsFile, {
    today,
    repository,
    source: options.exceptions || EXCEPTIONS_FILE,
  });

  const result = evaluate({
    parsed,
    exceptions,
    exceptionErrors: errors,
    today,
  });
  const summary = renderSummary(result, { today });
  out.write(`${summary}\n`);
  if (env.GITHUB_STEP_SUMMARY) {
    fs.appendFileSync(env.GITHUB_STEP_SUMMARY, `${summary}\n`);
  }
  return result.passed ? 0 : 1;
}

module.exports = {
  EXCEPTIONS_FILE,
  MAX_EXCEPTION_DAYS,
  evaluate,
  main,
  parseArgs,
  parseFindings,
  parseJsonStream,
  readExceptions,
  renderSummary,
};

if (require.main === module) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 2;
  }
}
