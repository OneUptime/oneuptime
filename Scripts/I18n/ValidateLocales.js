"use strict";

/*
 * Comprehensive translation sync & mistranslation validator across OneUptime.
 *
 * Covers every translated surface in the repository:
 *   1. All 8 JSON locale sets (Dashboard, AdminDashboard, StatusPage, Accounts,
 *      PublicDashboard, Docs, APIReference, Server):
 *        - file completeness, UTF-8 without BOM/CRLF, canonical JSON formatting
 *        - key parity, type parity, and exact key ordering vs en.json
 *        - no empty/whitespace translations
 *        - {{placeholder}} parity and malformed/unclosed placeholder detection
 *        - HTML tag parity and href preservation
 *        - URL, Markdown link target, inline code (`...`), and ENV_VAR preservation
 *        - balanced Markdown ** bold markers
 *        - wrong-script leak, control-char/mojibake, TODO(i18n), raw key-path leak,
 *          and transliterated brand-name ("OneUptime") mistranslation guards
 *        - Dashboard Progress/*.json baseline ratchet & untranslated prose guard
 *          for fully-translated locale sets
 *   2. Frontend nested t("a.b...") key sync against en.json across Dashboard,
 *      AdminDashboard, Accounts, StatusPage, and PublicDashboard.
 *   3. Docs sync & translation quality (Nav.ts <-> Locales <-> Content/en <->
 *      all 16 translated Docs languages): file parity, structural shape parity
 *      (headings, code fences & languages, ::: containers & @tab counts, callouts,
 *      {{PLACEHOLDERS}}, /docs links, screen: images), the facts of each line
 *      (DocsFacts.js), no sentence left in English (DocsEnglish.js), shrinking
 *      ratchet against untranslated English copies, partial-drift detection, and
 *      prose guards.
 *   4. API Reference template <-> locale key sync & HTML raw/escaped draw safety.
 *   5. Dashboard SetupGuide DocumentationTranslations completeness & quality.
 *
 * Run:  npm run i18n:validate
 * Optional flags:
 *   --only=locales|frontend-keys|docs|api-reference|setup-guides
 *   --json
 */

const fs = require("fs");
const path = require("path");
const { STAYS_ENGLISH, sentencesLeftInEnglish } = require("./DocsEnglish");
const { docsFactProblems } = require("./DocsFacts");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

// Feature set -> Locales directory (relative to repo root).
const LOCALE_DIRS = {
  Dashboard: "packages/App/FeatureSet/Dashboard/src/Locales",
  AdminDashboard: "packages/App/FeatureSet/AdminDashboard/src/Locales",
  StatusPage: "packages/App/FeatureSet/StatusPage/src/Locales",
  Accounts: "packages/App/FeatureSet/Accounts/src/Locales",
  PublicDashboard: "packages/App/FeatureSet/PublicDashboard/src/Locales",
  Docs: "packages/App/FeatureSet/Docs/Locales",
  APIReference: "packages/App/FeatureSet/APIReference/Locales",
  // What the server writes in a reader's language (Common/Server/Locales/README.md).
  Server: "rust/locales",
};

// en.json is the source of truth; these 17 locales must mirror it.
const LOCALES = [
  "de",
  "fr",
  "es",
  "it",
  "pt",
  "nl",
  "da",
  "no",
  "sv",
  "ru",
  "ja",
  "ko",
  "zh-CN",
  "zh-TW",
  "hi",
  "fa",
  "ar",
];

/*
 * The documentation - the docs site and the API Reference, which shares its
 * languages (Common/Types/Docs/DocsLanguage) - is written in every language
 * but these: an Arabic reader of the docs reads them in English.
 */
const NOT_IN_DOCS = ["ar"];
const DOCS_DIRS = ["Docs", "APIReference"];
const DOCS_TRANSLATED_LOCALES = LOCALES.filter((locale) => {
  return !NOT_IN_DOCS.includes(locale);
});

// Locale sets where every non-brand sentence must be translated (no verbatim English prose).
const FULLY_TRANSLATED_LOCALE_DIRS = new Set([
  "StatusPage",
  "Accounts",
  "PublicDashboard",
  "Docs",
  "APIReference",
]);

// Multi-word (>=4 words) proper brand/product names legitimately kept identical to English.
const MULTI_WORD_SAME_AS_ENGLISH_ALLOWLIST = new Set([
  "Apple Calendar / Outlook",
  "AWS ECS / Fargate",
  "Gemini CLI & GitHub Copilot",
  "Prometheus, Loki, Splunk, Datadog & Sentry",
]);

/*
 * Shrinking baseline of Docs pages whose non-English copies are currently
 * English stand-ins. It is empty: the last four (installation/air-gapped,
 * self-hosted/hardening, self-hosted/nist-800-53 and
 * self-hosted/supply-chain-security) were translated in #13406.
 *
 * This list ONLY shrinks:
 *   - Any docs page left untranslated in any language fails CI immediately.
 *   - When a page listed here is translated, CI fails with a reminder to
 *     delete its entry here so it can never regress back to English.
 */
const KNOWN_UNTRANSLATED_DOCS_PAGES = new Set([]);

const FRONTEND_APPS = [
  "Dashboard",
  "AdminDashboard",
  "Accounts",
  "StatusPage",
  "PublicDashboard",
];

const LANGUAGES_WITHOUT_ONE_FORM = new Set(["ja", "ko", "zh-CN", "zh-TW"]);
const VALID_DOCS_CALLOUTS = new Set([
  "NOTE",
  "TIP",
  "IMPORTANT",
  "WARNING",
  "CAUTION",
]);
const KNOWN_DOCS_CONTAINERS = new Set([
  "steps",
  "tabs",
  "cards",
  "details",
  "note",
  "tip",
  "important",
  "warning",
  "caution",
]);

// Example/placeholder hostnames whose URLs may be localized or paraphrased in examples.
const EXAMPLE_HOSTNAMES = new Set([
  "example.com",
  "example.org",
  "example.net",
  "yourcompany.com",
  "company.com",
  "acme.com",
  "localhost",
  "127.0.0.1",
]);

/*
 * A {{placeholder}} - or, in a last alternative, a "{{" that starts none,
 * taken up to the next "}" so the search goes on after it (no "{{" in it
 * starts one either). Tried alone, the first alternative read on to that "}"
 * again from every "{{" before it. Only the placeholders are kept: they are
 * what /\{\{[^}]+\}\}/g matched.
 */
const PLACEHOLDER_OR_UNCLOSED = /\{\{[^}]+\}\}|\{\{[^}]*/g;

// Fence pattern taking the full delimiter run whole (linear-time).
const FENCE_LINE = /^(`{3,}(?!`)|~{3,}(?!~))(.*)$/;
const BLOCKQUOTE_MARKERS = /^(?:>\s*)+/;
const LETTER = /\p{L}/u;

// Inline HTML tags used in API Reference & UI strings.
const ALLOWED_HTML_TAG_NAMES = "a|b|br|code|em|i|kbd|strong";
const HTML_TAG_TOKEN = new RegExp(
  `<\\/?(?:${ALLOWED_HTML_TAG_NAMES})(?:\\s[^<>]*)?\\/?>`,
  "gi",
);
const TAG_IN_STRING = new RegExp(
  `<\\/?(?:${ALLOWED_HTML_TAG_NAMES})(?=[\\s/>])`,
);
const MARKUP_AT_START = new RegExp(
  `^(?:<\\/?(?:${ALLOWED_HTML_TAG_NAMES})(?:\\s[^<>]*)?\\/?>|&(?:[a-zA-Z][a-zA-Z0-9]*|#\\d+|#x[0-9a-fA-F]+);)`,
);
const HREF_ATTR = /\bhref="([^"]*)"/g;
const URL_PATTERN = /https?:\/\/[A-Za-z0-9._~:/?#[\]@!$&'()*+,;=%-]+/g;
const BACKTICK_SPAN = /`[^`\n]+`/g;
const ENV_VAR_PATTERN = /\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+){2,}\b/g;
const MD_LINK_TARGET = /\]\(([^)\s]+)\)/g;
const DOCS_PLACEHOLDER = /\{\{[A-Z0-9_]+\}\}/g;
const SCREEN_REF = /\]\(screen:([^)]+)\)/g;

// Unicode script detectors for catching wrong-language / wrong-script leaks.
const SCRIPTS = {
  cyrillic: /\p{Script=Cyrillic}/u,
  arabic: /\p{Script=Arabic}/u,
  devanagari: /\p{Script=Devanagari}/u,
  hangul: /\p{Script=Hangul}/u,
  kana: /[\p{Script=Hiragana}\p{Script=Katakana}]/u,
  han: /\p{Script=Han}/u,
};

const FORBIDDEN_SCRIPTS_BY_LOCALE = {
  da: ["cyrillic", "arabic", "devanagari", "hangul", "kana", "han"],
  de: ["cyrillic", "arabic", "devanagari", "hangul", "kana", "han"],
  es: ["cyrillic", "arabic", "devanagari", "hangul", "kana", "han"],
  fr: ["cyrillic", "arabic", "devanagari", "hangul", "kana", "han"],
  it: ["cyrillic", "arabic", "devanagari", "hangul", "kana", "han"],
  nl: ["cyrillic", "arabic", "devanagari", "hangul", "kana", "han"],
  no: ["cyrillic", "arabic", "devanagari", "hangul", "kana", "han"],
  pt: ["cyrillic", "arabic", "devanagari", "hangul", "kana", "han"],
  sv: ["cyrillic", "arabic", "devanagari", "hangul", "kana", "han"],
  ru: ["arabic", "devanagari", "hangul", "kana", "han"],
  ar: ["cyrillic", "devanagari", "hangul", "kana", "han"],
  fa: ["cyrillic", "devanagari", "hangul", "kana", "han"],
  hi: ["cyrillic", "arabic", "hangul", "kana", "han"],
  ja: ["cyrillic", "arabic", "devanagari", "hangul"],
  ko: ["cyrillic", "arabic", "devanagari", "kana"],
  "zh-CN": ["cyrillic", "arabic", "devanagari", "hangul", "kana"],
  "zh-TW": ["cyrillic", "arabic", "devanagari", "hangul", "kana"],
};

/*
 * Transliterated spellings of the brand name "OneUptime" in non-Latin scripts.
 * "OneUptime" must stay in Latin letters across every locale so branding is
 * consistent and productNamePostProcessor can replace it on an installation
 * that goes by another name.
 */
const TRANSLITERATED_ONEUPTIME =
  /\u0648\u0627\u0646[\u200C\s]?\u0622\u067E[\u200C\s]?\u062A\u0627\u06CC\u0645|\u0648\u0646[\u200C\s]?\u0623\u0628[\u200C\s]?\u062A\u0627\u064A\u0645|\u0935\u0928\u0905\u092A\u091F\u093E\u0907\u092E|\u0412\u0430\u043D\u0410\u043F\u0442\u0430\u0439\u043C|\u30EF\u30F3\u30A2\u30C3\u30D7\u30BF\u30A4\u30E0|\uC6D0\uC5C5\uD0C0\uC784/;

const UNTRANSLATED_MARKER = "TODO(i18n)";
const SENTENCE_LETTERS = 20;
const ENGLISH_COPY_SHARE = 0.5;
const PARTIAL_ENGLISH_SHARE = 0.25;
const PARTIAL_MIN_SENTENCES = 4;
/*
 * The line below which a generator writes a docs page. npm run
 * generate-settings writes the settings reference's tables under it, group
 * headings and all, from the list of settings and in English in every
 * language, so a translation never drifts from the list (REFERENCE_MARKER
 * and renderSettingsReference, packages/Common/Server/Config/SettingFiles.ts).
 * Only the page above it is written by hand and translated, so only that is
 * read for English left untranslated. A translation keeps the English page's
 * line in its place, line for line, so it cannot hide English of its own
 * below one.
 */
const GENERATED_REST_MARKER = /^<!-- Everything below is made by npm run \S+ /;
const NOT_PROSE_PREFIXES = ["|", ":::", "@tab", "<!--"];
const NOT_WORDS = [
  { holds: "`", pattern: /`[^`\n]*`/g },
  { holds: "](", pattern: /\]\([^)\s]*\)/g },
  { holds: "://", pattern: /https?:\/\/\S+/g },
  { holds: "{{", pattern: PLACEHOLDER_OR_UNCLOSED },
];

const NESTED_KEY_CALL =
  /\bt\(\s*(["'`])([A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z0-9_]+)+)\1/g;
const BLOCK_COMMENT = /\/\*[\s\S]*?\*\//g;
const LINE_COMMENT = /(^|\s)\/\/.*$/gm;

// The locales a feature set's en.json is mirrored in.
function localesOf(featureSet) {
  return DOCS_DIRS.includes(featureSet) ? DOCS_TRANSLATED_LOCALES : LOCALES;
}

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function flatten(node, prefix, out) {
  if (isPlainObject(node)) {
    for (const key of Object.keys(node)) {
      flatten(node[key], prefix ? `${prefix}\u0000${key}` : key, out);
    }
  } else if (typeof node === "string") {
    out[prefix] = node;
  }
  return out;
}

function collectLeafEntries(node, prefix, out) {
  if (isPlainObject(node)) {
    for (const key of Object.keys(node)) {
      collectLeafEntries(
        node[key],
        prefix ? `${prefix}\u0000${key}` : key,
        out,
      );
    }
  } else {
    out.push({ key: prefix, value: node });
  }
  return out;
}

function keyPathsInOrder(tree, prefix, out) {
  if (!isPlainObject(tree)) {
    return out;
  }
  for (const key of Object.keys(tree)) {
    const keyPath = prefix ? `${prefix}\u0000${key}` : key;
    out.push(keyPath);
    if (isPlainObject(tree[key])) {
      keyPathsInOrder(tree[key], keyPath, out);
    }
  }
  return out;
}

function firstOrderDifference(localeTree, englishTree) {
  const ours = keyPathsInOrder(localeTree, "", []);
  const theirs = keyPathsInOrder(englishTree, "", []);
  const format = (keyPath) => {
    return keyPath === undefined
      ? "(nothing)"
      : keyPath.split("\u0000").join(" > ");
  };

  for (let i = 0; i < Math.max(ours.length, theirs.length); i++) {
    if (ours[i] !== theirs[i]) {
      return `${format(ours[i])} where en.json has ${format(theirs[i])}`;
    }
  }
  return null;
}

function extractPlaceholders(text) {
  const valid = [];
  const malformed = [];
  let remainder = text;

  const matches = text.match(PLACEHOLDER_OR_UNCLOSED) || [];
  for (const match of matches) {
    if (match.endsWith("}}") && match.length > 4) {
      const inner = match.slice(2, -2);
      if (inner.includes("{") || inner.trim() === "") {
        malformed.push(match);
      } else {
        valid.push(match);
      }
    } else {
      malformed.push(match);
    }
  }

  // Strip valid {{...}} placeholders by exact match to check stray braces.
  for (const ph of valid) {
    remainder = remainder.split(ph).join("");
  }

  if (remainder.includes("{{") || remainder.includes("}}")) {
    malformed.push("stray-double-brace");
  }

  return { valid: new Set(valid.sort()), malformed, remainder };
}

function placeholderSet(text) {
  return extractPlaceholders(text).valid;
}

/*
 * The placeholders a value must keep. A one form may name its count or not:
 * English says "Show 1 more", while Russian's one form also serves 21 and 31,
 * so it says "Показать ещё {{count}}". Every other placeholder must be there.
 */
function placeholdersToKeep(key, placeholders) {
  if (!String(key).endsWith("_one")) {
    return placeholders;
  }

  const kept = new Set(placeholders);
  kept.delete("{{count}}");

  return kept;
}

function eqSet(a, b) {
  if (a.size !== b.size) {
    return false;
  }
  for (const v of a) {
    if (!b.has(v)) {
      return false;
    }
  }
  return true;
}

function hasControlOrReplacementChar(text) {
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (
      code === 0xfffd ||
      (code >= 0x00 && code <= 0x08) ||
      code === 0x0b ||
      code === 0x0c ||
      (code >= 0x0e && code <= 0x1f)
    ) {
      return true;
    }
  }
  return false;
}

function normalizedHtmlTags(text) {
  const matches = text.match(HTML_TAG_TOKEN) || [];
  return matches
    .map((tag) => {
      const body = tag.slice(1, -1).trim();
      const isClosing = body.startsWith("/");
      const namePart = isClosing ? body.slice(1) : body;
      const spaceAt = namePart.search(/[\s/]/);
      const name = (
        spaceAt === -1 ? namePart : namePart.slice(0, spaceAt)
      ).toLowerCase();
      return isClosing ? `/${name}` : name;
    })
    .sort();
}

function extractHrefs(text) {
  const hrefs = [];
  for (const match of text.matchAll(HREF_ATTR)) {
    hrefs.push(match[1]);
  }
  return hrefs.sort();
}

function isExampleUrl(rawUrl) {
  try {
    const parsed = new URL(rawUrl);
    const host = parsed.hostname.toLowerCase();
    if (EXAMPLE_HOSTNAMES.has(host)) {
      return true;
    }
    for (const exampleHost of EXAMPLE_HOSTNAMES) {
      if (host.endsWith(`.${exampleHost}`)) {
        return true;
      }
    }
    return false;
  } catch {
    return true;
  }
}

function extractNonExampleUrls(text) {
  const matches = text.match(URL_PATTERN) || [];
  const urls = [];
  for (const raw of matches) {
    const cleaned = raw.replace(/[.,;:!?)]+$/, "");
    if (!isExampleUrl(cleaned)) {
      urls.push(cleaned);
    }
  }
  return urls;
}

function findForbiddenScript(locale, text, englishText) {
  const forbidden = FORBIDDEN_SCRIPTS_BY_LOCALE[locale] || [];
  for (const scriptName of forbidden) {
    const pattern = SCRIPTS[scriptName];
    if (pattern && pattern.test(text) && !pattern.test(englishText || "")) {
      return scriptName;
    }
  }
  return null;
}

function formatKey(key) {
  return key.replace(/\u0000/g, ".");
}

function isMultiWordEnglishProse(text) {
  const words = text.trim().split(/\s+/);
  return words.length >= 4 && /[a-z]{3,}/.test(text);
}

function countDoubleAsterisks(text) {
  let count = 0;
  let index = text.indexOf("**");
  while (index !== -1) {
    count++;
    index = text.indexOf("**", index + 2);
  }
  return count;
}

function validateStringPair({
  locale,
  key,
  englishValue,
  localeValue,
  checkUntranslatedProse,
}) {
  const issues = [];
  const displayKey = formatKey(key);

  if (typeof localeValue !== "string") {
    issues.push({
      category: "not-a-string",
      key: displayKey,
      detail: `expected string, got ${typeof localeValue}`,
    });
    return issues;
  }

  if (localeValue.trim() === "" && englishValue.trim() !== "") {
    issues.push({ category: "empty", key: displayKey });
    return issues;
  }

  // Placeholders: set equality + malformed/unclosed braces + single-brace typos.
  if (
    englishValue.includes("{") ||
    englishValue.includes("}") ||
    localeValue.includes("{") ||
    localeValue.includes("}")
  ) {
    const enPh = extractPlaceholders(englishValue);
    const locPh = extractPlaceholders(localeValue);
    if (
      !eqSet(
        placeholdersToKeep(key, enPh.valid),
        placeholdersToKeep(key, locPh.valid),
      )
    ) {
      issues.push({
        category: "placeholder-broken",
        key: displayKey,
        detail: `expected ${JSON.stringify([...enPh.valid])}, found ${JSON.stringify([...locPh.valid])}`,
      });
    } else if (locPh.malformed.length > 0 && enPh.malformed.length === 0) {
      issues.push({
        category: "placeholder-malformed",
        key: displayKey,
        detail: locPh.malformed.join(", "),
      });
    } else if (
      enPh.valid.size > 0 &&
      (locPh.remainder.includes("{") || locPh.remainder.includes("}")) &&
      !(enPh.remainder.includes("{") || enPh.remainder.includes("}"))
    ) {
      issues.push({
        category: "placeholder-single-brace",
        key: displayKey,
        detail: "stray single brace in string with {{placeholder}}",
      });
    }
  }

  // Control characters & U+FFFD mojibake.
  if (
    hasControlOrReplacementChar(localeValue) &&
    !hasControlOrReplacementChar(englishValue)
  ) {
    issues.push({ category: "control-or-mojibake", key: displayKey });
  }

  // Untranslated marker leak.
  if (
    localeValue.includes(UNTRANSLATED_MARKER) &&
    !englishValue.includes(UNTRANSLATED_MARKER)
  ) {
    issues.push({ category: "todo-marker", key: displayKey });
  }

  // Raw nested key path leaked as translation value (e.g., "pages.errors.intro").
  if (
    key.includes("\u0000") &&
    localeValue === displayKey &&
    englishValue !== displayKey
  ) {
    issues.push({ category: "raw-key-leak", key: displayKey });
  }

  // Brand name transliteration guard.
  if (TRANSLITERATED_ONEUPTIME.test(localeValue)) {
    issues.push({
      category: "brand-transliterated",
      key: displayKey,
      detail: "keep 'OneUptime' in Latin letters",
    });
  }

  // Wrong-script leak detection.
  const badScript = findForbiddenScript(locale, localeValue, englishValue);
  if (badScript) {
    issues.push({
      category: "wrong-script",
      key: displayKey,
      detail: `unexpected ${badScript} script in ${locale}`,
    });
  }

  if (localeValue !== englishValue) {
    // HTML tags & hrefs must stay intact.
    if (englishValue.includes("<") || localeValue.includes("<")) {
      const enTags = normalizedHtmlTags(englishValue);
      const locTags = normalizedHtmlTags(localeValue);
      if (enTags.join("|") !== locTags.join("|")) {
        issues.push({
          category: "html-tags-broken",
          key: displayKey,
          detail: `expected ${JSON.stringify(enTags)}, found ${JSON.stringify(locTags)}`,
        });
      }

      if (englishValue.includes('href="') || localeValue.includes('href="')) {
        const enHrefs = extractHrefs(englishValue);
        const locHrefs = extractHrefs(localeValue);
        if (enHrefs.join("|") !== locHrefs.join("|")) {
          issues.push({
            category: "href-changed",
            key: displayKey,
            detail: `expected ${JSON.stringify(enHrefs)}, found ${JSON.stringify(locHrefs)}`,
          });
        }
      }
    }

    // Non-example URLs must be preserved verbatim.
    if (englishValue.includes("://")) {
      for (const url of extractNonExampleUrls(englishValue)) {
        if (!localeValue.includes(url)) {
          issues.push({
            category: "url-changed",
            key: displayKey,
            detail: `missing URL ${url}`,
          });
        }
      }
    }

    // Markdown link targets [text](url) must stay intact.
    if (englishValue.includes("](")) {
      const enMdUrls = [...englishValue.matchAll(MD_LINK_TARGET)]
        .map((m) => {
          return m[1];
        })
        .sort();
      if (enMdUrls.length > 0) {
        const locMdUrls = [...localeValue.matchAll(MD_LINK_TARGET)]
          .map((m) => {
            return m[1];
          })
          .sort();
        if (enMdUrls.join("|") !== locMdUrls.join("|")) {
          issues.push({
            category: "markdown-link-changed",
            key: displayKey,
            detail: `expected ${JSON.stringify(enMdUrls)}, found ${JSON.stringify(locMdUrls)}`,
          });
        }
      }
    }

    // Inline backtick code spans must stay verbatim.
    if (englishValue.includes("`")) {
      const enBackticks = (englishValue.match(BACKTICK_SPAN) || []).sort();
      if (enBackticks.length > 0) {
        const locBackticks = (localeValue.match(BACKTICK_SPAN) || []).sort();
        if (enBackticks.join("|") !== locBackticks.join("|")) {
          issues.push({
            category: "inline-code-changed",
            key: displayKey,
            detail: `expected ${JSON.stringify(enBackticks)}, found ${JSON.stringify(locBackticks)}`,
          });
        }
      }
    }

    // 3+ segment uppercase environment variable names must stay verbatim.
    if (englishValue.includes("_")) {
      const enEnvs = englishValue.match(ENV_VAR_PATTERN) || [];
      for (const envVar of enEnvs) {
        if (!localeValue.includes(envVar)) {
          issues.push({
            category: "env-var-changed",
            key: displayKey,
            detail: `missing ${envVar}`,
          });
        }
      }
    }

    // Markdown bold (**) balance.
    if (
      (englishValue.includes("**") || localeValue.includes("**")) &&
      countDoubleAsterisks(englishValue) % 2 === 0 &&
      countDoubleAsterisks(localeValue) % 2 !== 0
    ) {
      issues.push({ category: "unbalanced-bold", key: displayKey });
    }
  } else if (
    checkUntranslatedProse &&
    isMultiWordEnglishProse(englishValue) &&
    !MULTI_WORD_SAME_AS_ENGLISH_ALLOWLIST.has(englishValue)
  ) {
    issues.push({ category: "untranslated-prose", key: displayKey });
  }

  return issues;
}

function readJsonStrict(filePath) {
  const raw = fs.readFileSync(filePath, "utf8");
  const formatErrors = [];

  if (raw.charCodeAt(0) === 0xfeff) {
    formatErrors.push("UTF-8 BOM present");
  }
  if (raw.includes("\r\n")) {
    formatErrors.push("CRLF line endings (expected LF)");
  }

  const parsed = JSON.parse(raw);
  if (!isPlainObject(parsed)) {
    throw new Error("root JSON value must be an object");
  }

  const canonical = `${JSON.stringify(parsed, null, 2)}\n`;
  if (raw !== canonical && formatErrors.length === 0) {
    formatErrors.push("not canonical 2-space JSON with trailing newline");
  }

  return { raw, parsed, formatErrors };
}

function hasNoLettersOutsidePlaceholders(text) {
  const stripped = text.replace(PLACEHOLDER_OR_UNCLOSED, (match) => {
    return match.endsWith("}}") ? "" : match;
  });
  return !LETTER.test(stripped);
}

function checkDashboardBaseline({
  repoRoot,
  locale,
  enFlat,
  enKeys,
  locFlat,
  pluralBases,
}) {
  const trackingDir = path.join(
    repoRoot,
    "packages/App/FeatureSet/Dashboard/i18n",
  );
  const globalSamePath = path.join(trackingDir, "SameAsEnglish.json");
  const progressPath = path.join(trackingDir, "Progress", `${locale}.json`);

  if (!fs.existsSync(progressPath)) {
    return `missing baseline file ${path.relative(repoRoot, progressPath)}`;
  }

  const globalSame = fs.existsSync(globalSamePath)
    ? JSON.parse(fs.readFileSync(globalSamePath, "utf8"))
    : [];
  const progress = JSON.parse(fs.readFileSync(progressPath, "utf8"));
  const allowed = new Set([...globalSame, ...(progress.sameAsEnglish || [])]);

  let untranslated = 0;
  for (const key of enKeys) {
    const ev = enFlat[key];
    const lv = locFlat[key];
    if (lv === ev) {
      const isUnusedOne =
        !key.includes("\u0000") &&
        key.endsWith("_one") &&
        pluralBases.has(key.slice(0, -4)) &&
        LANGUAGES_WITHOUT_ONE_FORM.has(locale);
      if (
        !isUnusedOne &&
        !hasNoLettersOutsidePlaceholders(ev) &&
        !allowed.has(ev)
      ) {
        untranslated++;
      }
    }
  }

  // As getBaselineRegression in Dashboard/scripts/i18n/LocaleStatus.ts counts it.
  const allowedUntranslated = progress.baseline?.untranslated ?? 0;
  const regression = untranslated - allowedUntranslated;

  if (regression > 0) {
    return `${regression} more untranslated than its baseline allows (${untranslated} of ${enKeys.length} keys, baseline ${allowedUntranslated}): a translation was lost, or a new sentence is still in English`;
  }
  return null;
}

function validateLocaleDirectory({
  name,
  dirPath,
  locales,
  repoRoot,
  checkDashboardRatchet,
  checkUntranslatedProse,
}) {
  const errors = [];
  let totalUntranslated = 0;

  const enPath = path.join(dirPath, "en.json");
  let enData;
  try {
    enData = readJsonStrict(enPath);
  } catch (e) {
    errors.push(`${name}: cannot read ${enPath}: ${e.message}`);
    return { errors, totalUntranslated };
  }

  if (enData.formatErrors.length > 0) {
    errors.push(`${name}/en: ${enData.formatErrors.join("; ")}`);
  }

  const enLeaves = collectLeafEntries(enData.parsed, "", []);
  for (const leaf of enLeaves) {
    if (typeof leaf.value !== "string") {
      errors.push(
        `${name}/en: non-string leaf ${formatKey(leaf.key)} (${typeof leaf.value})`,
      );
    } else if (leaf.value.trim() === "") {
      errors.push(`${name}/en: empty string value for ${formatKey(leaf.key)}`);
    }
  }

  const enFlat = flatten(enData.parsed, "", {});
  const enKeys = Object.keys(enFlat);
  const pluralBases = new Set(
    enKeys
      .filter((k) => {
        return (
          !k.includes("\u0000") &&
          k.endsWith("_one") &&
          Object.prototype.hasOwnProperty.call(enFlat, k.slice(0, -4))
        );
      })
      .map((k) => {
        return k.slice(0, -4);
      }),
  );

  // Check for unexpected extra JSON locale files in the directory.
  const expectedFiles = new Set([
    "en.json",
    "SameAsEnglish.json",
    ...locales.map((l) => {
      return `${l}.json`;
    }),
  ]);
  for (const entry of fs.readdirSync(dirPath)) {
    if (entry.endsWith(".json") && !expectedFiles.has(entry)) {
      errors.push(`${name}: unexpected locale file ${entry}`);
    }
  }

  for (const locale of locales) {
    const locPath = path.join(dirPath, `${locale}.json`);
    let locData;
    try {
      locData = readJsonStrict(locPath);
    } catch (e) {
      errors.push(`${name}/${locale}: invalid or missing JSON (${e.message})`);
      continue;
    }

    const locFlat = flatten(locData.parsed, "", {});
    const locLeaves = new Map(
      collectLeafEntries(locData.parsed, "", []).map((entry) => {
        return [entry.key, entry.value];
      }),
    );

    const missing = enKeys.filter((k) => {
      return !locLeaves.has(k);
    });
    const extra = [...locLeaves.keys()].filter((k) => {
      return !Object.prototype.hasOwnProperty.call(enFlat, k);
    });

    const issuesByCategory = new Map();
    const recordIssue = (category, text) => {
      if (!issuesByCategory.has(category)) {
        issuesByCategory.set(category, []);
      }
      issuesByCategory.get(category).push(text);
    };

    for (const key of enKeys) {
      if (!locLeaves.has(key)) {
        continue;
      }
      const lv = locLeaves.get(key);
      const ev = enFlat[key];
      if (lv === ev) {
        totalUntranslated++;
      }
      const pairIssues = validateStringPair({
        locale,
        key,
        englishValue: ev,
        localeValue: lv,
        checkUntranslatedProse,
      });
      for (const issue of pairIssues) {
        recordIssue(
          issue.category,
          issue.detail ? `${issue.key} (${issue.detail})` : issue.key,
        );
      }
    }

    const orderDiff =
      missing.length === 0 && extra.length === 0
        ? firstOrderDifference(locData.parsed, enData.parsed)
        : null;

    if (orderDiff) {
      recordIssue("key-order", orderDiff);
    }
    if (locData.formatErrors.length > 0) {
      recordIssue("formatting", locData.formatErrors.join("; "));
    }

    if (checkDashboardRatchet && missing.length === 0 && extra.length === 0) {
      const ratchetErr = checkDashboardBaseline({
        repoRoot,
        locale,
        enFlat,
        enKeys,
        locFlat,
        pluralBases,
      });
      if (ratchetErr) {
        recordIssue("baseline-regression", ratchetErr);
      }
    }

    if (missing.length > 0 || extra.length > 0 || issuesByCategory.size > 0) {
      const parts = [];
      if (missing.length > 0) {
        parts.push(`missing=${missing.length}`);
      }
      if (extra.length > 0) {
        parts.push(`extra=${extra.length}`);
      }
      for (const [cat, items] of issuesByCategory) {
        parts.push(`${cat}=${items.length}`);
      }
      const lines = [`${name}/${locale}: ${parts.join(" ")}`];
      const pushSamples = (label, arr) => {
        if (arr.length > 0) {
          const shown = arr
            .slice(0, 6)
            .map((x) => {
              return typeof x === "string" ? formatKey(x) : String(x);
            })
            .join(" | ");
          lines.push(
            `    ${label}: ${shown}${arr.length > 6 ? ` ... (+${arr.length - 6})` : ""}`,
          );
        }
      };
      pushSamples("missing", missing);
      pushSamples("extra", extra);
      for (const [cat, items] of issuesByCategory) {
        pushSamples(cat, items);
      }
      errors.push(lines.join("\n"));
    }
  }

  return { errors, totalUntranslated };
}

function validateAllLocales(repoRoot) {
  const errors = [];
  let totalUntranslated = 0;

  for (const [name, relDir] of Object.entries(LOCALE_DIRS)) {
    const dirPath = path.join(repoRoot, relDir);
    const result = validateLocaleDirectory({
      name,
      dirPath,
      locales: localesOf(name),
      repoRoot,
      checkDashboardRatchet: name === "Dashboard",
      checkUntranslatedProse: FULLY_TRANSLATED_LOCALE_DIRS.has(name),
    });
    errors.push(...result.errors);
    totalUntranslated += result.totalUntranslated;
  }

  return { errors, totalUntranslated };
}

function walkFiles(dir, predicate, out = []) {
  if (!fs.existsSync(dir)) {
    return out;
  }
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "node_modules") {
      continue;
    }
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walkFiles(full, predicate, out);
    } else if (predicate(full, entry.name)) {
      out.push(full);
    }
  }
  return out;
}

function getNestedValue(tree, segments) {
  let cursor = tree;
  for (const segment of segments) {
    if (
      isPlainObject(cursor) &&
      Object.prototype.hasOwnProperty.call(cursor, segment)
    ) {
      cursor = cursor[segment];
    } else {
      return undefined;
    }
  }
  return cursor;
}

function stripJsComments(source) {
  return source
    .replace(BLOCK_COMMENT, (comment) => {
      return comment.replace(/[^\n]/g, " ");
    })
    .replace(LINE_COMMENT, "$1");
}

function validateFrontendNestedKeys(repoRoot) {
  const errors = [];
  let checkedCalls = 0;

  for (const app of FRONTEND_APPS) {
    const srcDir = path.join(repoRoot, "packages/App/FeatureSet", app, "src");
    const enPath = path.join(srcDir, "Locales/en.json");
    if (!fs.existsSync(enPath)) {
      continue;
    }
    const enTree = JSON.parse(fs.readFileSync(enPath, "utf8"));
    const files = walkFiles(srcDir, (full, name) => {
      return (
        !full.includes(`${path.sep}Locales${path.sep}`) &&
        (name.endsWith(".ts") || name.endsWith(".tsx"))
      );
    });

    const missing = [];
    for (const file of files) {
      const code = stripJsComments(fs.readFileSync(file, "utf8"));
      for (const match of code.matchAll(NESTED_KEY_CALL)) {
        checkedCalls++;
        const key = match[2];
        if (typeof getNestedValue(enTree, key.split(".")) !== "string") {
          missing.push(`${path.relative(repoRoot, file)}: ${key}`);
        }
      }
    }

    if (missing.length > 0) {
      errors.push(
        `Frontend nested keys (${app}): ${missing.length} undefined key(s)\n    ${missing.slice(0, 8).join(" | ")}${missing.length > 8 ? ` ... (+${missing.length - 8})` : ""}`,
      );
    }
  }

  return { errors, checkedCalls };
}

// --- Docs Markdown sync & translation quality ---

function hasSentenceLetters(text) {
  let letters = 0;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    const isLetter =
      (code >= 0x41 && code <= 0x5a) ||
      (code >= 0x61 && code <= 0x7a) ||
      (code > 0x7f && LETTER.test(text.charAt(i)));
    if (isLetter) {
      letters++;
      if (letters >= SENTENCE_LETTERS) {
        return true;
      }
    }
  }
  return false;
}

function isProseSentence(line) {
  if (
    line.length < SENTENCE_LETTERS ||
    NOT_PROSE_PREFIXES.some((prefix) => {
      return line.startsWith(prefix);
    })
  ) {
    return false;
  }

  let words = line;
  for (const item of NOT_WORDS) {
    if (words.includes(item.holds)) {
      words = words.replace(item.pattern, " ");
    }
  }
  return hasSentenceLetters(words);
}

function analyzeDocsMarkdown(markdown) {
  const sentences = [];
  const proseLines = [];
  const headings = [];
  const codeLangs = [];
  const containers = [];
  const callouts = [];
  const invalidCallouts = [];
  const unknownContainers = [];
  const docsLinks = new Set();
  const screens = [];
  const lines = markdown.split("\n");

  const firstLine = (lines[0] || "").trim();
  const hasH1OnLine1 = firstLine.startsWith("# ") && firstLine.length > 2;

  let openFence = null;
  let containerDepth = 0;
  let unclosedContainer = false;
  let tabCount = 0;
  // The generator's line and its number, once read: what follows is the generator's, not prose to translate.
  let generatedRestMarker = "";
  let generatedRestLine = 0;
  let lineNumber = 0;

  for (const rawLine of lines) {
    lineNumber++;
    const trimmed = rawLine.trim();
    const unquoted = trimmed.startsWith(">")
      ? trimmed.replace(BLOCKQUOTE_MARKERS, "")
      : trimmed;
    const fence =
      unquoted.startsWith("`") || unquoted.startsWith("~")
        ? unquoted.match(FENCE_LINE)
        : null;

    if (openFence !== null) {
      if (
        fence &&
        fence[1][0] === openFence[0] &&
        fence[1].length >= openFence.length &&
        fence[2].trim() === ""
      ) {
        openFence = null;
      }
      continue;
    }

    if (fence) {
      openFence = fence[1];
      const langToken = fence[2].trim().split(/\s+/)[0] || "";
      codeLangs.push(langToken.toLowerCase());
      continue;
    }

    proseLines.push(rawLine);

    if (!generatedRestMarker && GENERATED_REST_MARKER.test(trimmed)) {
      generatedRestMarker = trimmed;
      generatedRestLine = lineNumber;
    }

    if (!generatedRestMarker && isProseSentence(unquoted)) {
      sentences.push(unquoted);
    }

    const headingMatch = trimmed.match(/^(#{1,6})\s+/);
    if (headingMatch) {
      headings.push(headingMatch[1].length);
    }

    if (trimmed === ":::") {
      if (containerDepth === 0) {
        unclosedContainer = true;
      } else {
        containerDepth--;
      }
      containers.push("close");
    } else if (trimmed.startsWith(":::")) {
      const containerName = trimmed.slice(3).trim().split(/\s+/)[0] || "";
      if (!KNOWN_DOCS_CONTAINERS.has(containerName)) {
        unknownContainers.push(containerName || "(empty)");
      }
      containerDepth++;
      containers.push(containerName);
    } else if (trimmed.startsWith("@tab ")) {
      tabCount++;
    }

    if (trimmed.startsWith(">")) {
      const calloutMatch = unquoted.match(/^\[!([^\]]+)\]/);
      if (calloutMatch) {
        const marker = calloutMatch[1];
        if (VALID_DOCS_CALLOUTS.has(marker)) {
          callouts.push(marker);
        } else {
          invalidCallouts.push(`[!${marker}]`);
        }
      }
    }

    for (const linkMatch of rawLine.matchAll(/\]\((\/docs\/[^)#\s]+)/g)) {
      docsLinks.add(linkMatch[1]);
    }
    for (const screenMatch of rawLine.matchAll(SCREEN_REF)) {
      screens.push(screenMatch[1]);
    }
  }

  if (containerDepth !== 0) {
    unclosedContainer = true;
  }

  const placeholders = [
    ...new Set(markdown.match(DOCS_PLACEHOLDER) || []),
  ].sort();

  return {
    hasH1OnLine1,
    sentences,
    prose: proseLines.join("\n"),
    headings: headings.join(","),
    codeLangs: codeLangs.join(","),
    containers: containers.join(","),
    tabCount,
    callouts: callouts.join(","),
    invalidCallouts,
    unknownContainers,
    unclosedContainer,
    unclosedFence: openFence !== null,
    placeholders: placeholders.join("|"),
    docsLinks: [...docsLinks].sort().join("|"),
    screens: screens.join(","),
    generatedRestMarker,
    generatedRestLine,
  };
}

// Where a page's generated part starts, as a drift message names it.
function describeGeneratedRest(info) {
  return info.generatedRestMarker
    ? `line ${info.generatedRestLine}: ${info.generatedRestMarker}`
    : "none";
}

function listMarkdownFilesRelative(dir, prefix = "", out = []) {
  if (!fs.existsSync(dir)) {
    return out;
  }
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isDirectory()) {
      listMarkdownFilesRelative(path.join(dir, entry.name), rel, out);
    } else if (entry.name.endsWith(".md")) {
      out.push(rel);
    }
  }
  return out.sort();
}

function validateDocsTranslations(repoRoot, options = {}) {
  const errors = [];
  const knownUntranslated =
    options.knownUntranslated || KNOWN_UNTRANSLATED_DOCS_PAGES;
  const staysEnglish = options.staysEnglish || STAYS_ENGLISH;
  const docsRoot = path.join(repoRoot, "packages/App/FeatureSet/Docs");
  const contentDir = path.join(docsRoot, "Content");
  const localesDir = path.join(docsRoot, "Locales");
  const navPath = path.join(docsRoot, "Utils/Nav.ts");
  const viewsDir = path.join(docsRoot, "Views");

  // 1. Nav.ts <-> Docs/Locales/en.json & Content/en sync.
  const enLocalePath = path.join(localesDir, "en.json");
  if (fs.existsSync(navPath) && fs.existsSync(enLocalePath)) {
    const navSrc = fs.readFileSync(navPath, "utf8");
    const enLocale = JSON.parse(fs.readFileSync(enLocalePath, "utf8"));
    const allNavKeys = new Set([
      ...Object.keys(enLocale.navSections || {}),
      ...Object.keys(enLocale.navGroups || {}),
      ...Object.keys(enLocale.navLinks || {}),
    ]);
    const missingNavTitles = [];
    for (const match of navSrc.matchAll(/\btitle:\s*"([^"]+)"/g)) {
      if (!allNavKeys.has(match[1])) {
        missingNavTitles.push(match[1]);
      }
    }
    if (missingNavTitles.length > 0) {
      errors.push(
        `Docs Nav.ts titles missing from Docs/Locales/en.json: ${missingNavTitles.slice(0, 8).join(" | ")}`,
      );
    }

    // Nav URLs <-> Content/en/*.md 1-to-1 sync.
    const navPagePaths = new Set();
    for (const match of navSrc.matchAll(/\burl:\s*"\/docs\/([^"]+)"/g)) {
      navPagePaths.add(`${match[1]}.md`);
    }
    const enFiles = listMarkdownFilesRelative(path.join(contentDir, "en"));
    const enFileSet = new Set(enFiles);

    const missingInEn = [...navPagePaths].filter((p) => {
      return !enFileSet.has(p);
    });
    const unlistedEn = enFiles.filter((p) => {
      return !navPagePaths.has(p);
    });
    if (missingInEn.length > 0) {
      errors.push(
        `Docs Nav.ts lists pages missing from Content/en: ${missingInEn.join(" | ")}`,
      );
    }
    if (unlistedEn.length > 0) {
      errors.push(
        `Docs Content/en has pages missing from Nav.ts: ${unlistedEn.join(" | ")}`,
      );
    }

    // Docs/Views/*.ejs t("ui.*") keys exist in Docs/Locales/en.json.
    if (fs.existsSync(viewsDir)) {
      const missingUiKeys = [];
      const ejsFiles = walkFiles(viewsDir, (_full, name) => {
        return name.endsWith(".ejs");
      });
      for (const file of ejsFiles) {
        const src = fs.readFileSync(file, "utf8");
        for (const match of src.matchAll(
          /\bt\(\s*["'](ui\.[^"']+)["']\s*[,)]/g,
        )) {
          const uiKey = match[1].slice(3);
          if (!Object.prototype.hasOwnProperty.call(enLocale.ui || {}, uiKey)) {
            missingUiKeys.push(`${path.relative(docsRoot, file)}: ${match[1]}`);
          }
        }
      }
      if (missingUiKeys.length > 0) {
        errors.push(
          `Docs Views reference undefined locale keys: ${missingUiKeys.slice(0, 8).join(" | ")}`,
        );
      }
    }
  }

  // 2. Content/en <-> all 16 translated language directories.
  const enDir = path.join(contentDir, "en");
  const enFiles = listMarkdownFilesRelative(enDir);
  const enFileSet = new Set(enFiles);
  const enAnalyzed = new Map();

  for (const rel of enFiles) {
    const raw = fs.readFileSync(path.join(enDir, rel), "utf8");
    const info = analyzeDocsMarkdown(raw);
    enAnalyzed.set(rel, {
      raw,
      info,
      sentenceSet: new Set(info.sentences),
    });
    if (!info.hasH1OnLine1) {
      errors.push(`Docs en/${rel}: missing '# Title' on line 1`);
    }
    if (info.unclosedFence) {
      errors.push(`Docs en/${rel}: unclosed fenced code block`);
    }
    if (info.unclosedContainer) {
      errors.push(`Docs en/${rel}: unclosed ::: container`);
    }
  }

  // Check for unexpected language directories under Content/.
  const expectedDirs = new Set(["en", ...DOCS_TRANSLATED_LOCALES]);
  for (const entry of fs.readdirSync(contentDir, { withFileTypes: true })) {
    if (entry.isDirectory() && !expectedDirs.has(entry.name)) {
      errors.push(
        `Docs Content/: unexpected language directory '${entry.name}'`,
      );
    }
  }

  // Track which known-untranslated pages are STILL untranslated in at least one language.
  const stillUntranslatedKnown = new Set();
  // The entries of STAYS_ENGLISH a translation needs.
  const stillEnglish = new Set();
  let checkedPages = 0;

  for (const lang of DOCS_TRANSLATED_LOCALES) {
    const langDir = path.join(contentDir, lang);
    if (!fs.existsSync(langDir)) {
      errors.push(`Docs Content/${lang}: language directory is missing`);
      continue;
    }

    const langFiles = listMarkdownFilesRelative(langDir);
    const langFileSet = new Set(langFiles);
    const missing = enFiles.filter((f) => {
      return !langFileSet.has(f);
    });
    const extra = langFiles.filter((f) => {
      return !enFileSet.has(f);
    });

    if (missing.length > 0) {
      errors.push(
        `Docs ${lang}: missing ${missing.length} translated page(s): ${missing.slice(0, 6).join(" | ")}${missing.length > 6 ? ` ... (+${missing.length - 6})` : ""}`,
      );
    }
    if (extra.length > 0) {
      errors.push(
        `Docs ${lang}: ${extra.length} orphaned page(s) not in Content/en: ${extra.slice(0, 6).join(" | ")}${extra.length > 6 ? ` ... (+${extra.length - 6})` : ""}`,
      );
    }

    for (const rel of enFiles) {
      if (!langFileSet.has(rel)) {
        continue;
      }
      checkedPages++;
      const filePath = path.join(langDir, rel);
      const raw = fs.readFileSync(filePath, "utf8");
      const enEntry = enAnalyzed.get(rel);
      const info = analyzeDocsMarkdown(raw);
      const pageProblems = [];

      if (!info.hasH1OnLine1) {
        pageProblems.push("missing '# Title' on line 1");
      }
      if (hasControlOrReplacementChar(raw)) {
        pageProblems.push("control character or U+FFFD mojibake");
      }
      if (info.unclosedFence) {
        pageProblems.push("unclosed fenced code block");
      }
      if (info.unclosedContainer) {
        pageProblems.push("unclosed ::: container");
      }
      if (info.unknownContainers.length > 0) {
        pageProblems.push(
          `unknown container(s): ${info.unknownContainers.join(", ")}`,
        );
      }
      if (info.invalidCallouts.length > 0) {
        pageProblems.push(
          `invalid/translated callout marker(s): ${info.invalidCallouts.join(", ")}`,
        );
      }
      if (info.headings !== enEntry.info.headings) {
        pageProblems.push(
          `heading levels drifted (en=[${enEntry.info.headings}] vs ${lang}=[${info.headings}])`,
        );
      }
      if (info.codeLangs !== enEntry.info.codeLangs) {
        pageProblems.push(
          `code fence languages drifted (en=[${enEntry.info.codeLangs}] vs ${lang}=[${info.codeLangs}])`,
        );
      }
      if (info.containers !== enEntry.info.containers) {
        pageProblems.push(
          `::: container structure drifted (en=[${enEntry.info.containers}] vs ${lang}=[${info.containers}])`,
        );
      }
      if (info.tabCount !== enEntry.info.tabCount) {
        pageProblems.push(
          `@tab count drifted (en=${enEntry.info.tabCount} vs ${lang}=${info.tabCount})`,
        );
      }
      if (info.callouts !== enEntry.info.callouts) {
        pageProblems.push(
          `callout sequence drifted (en=[${enEntry.info.callouts}] vs ${lang}=[${info.callouts}])`,
        );
      }
      if (info.placeholders !== enEntry.info.placeholders) {
        pageProblems.push(
          `{{PLACEHOLDER}} mismatch (en=[${enEntry.info.placeholders}] vs ${lang}=[${info.placeholders}])`,
        );
      }
      if (info.docsLinks !== enEntry.info.docsLinks) {
        pageProblems.push("internal /docs/... links drifted from English");
      }
      if (info.screens !== enEntry.info.screens) {
        pageProblems.push(
          `screen: images drifted (en=[${enEntry.info.screens}] vs ${lang}=[${info.screens}])`,
        );
      }
      if (
        info.generatedRestMarker !== enEntry.info.generatedRestMarker ||
        info.generatedRestLine !== enEntry.info.generatedRestLine
      ) {
        pageProblems.push(
          `generator's line drifted from English (en=[${describeGeneratedRest(enEntry.info)}] vs ${lang}=[${describeGeneratedRest(info)}])`,
        );
      }
      if (TRANSLITERATED_ONEUPTIME.test(info.prose)) {
        pageProblems.push("transliterated 'OneUptime' brand name");
      }

      const facts = docsFactProblems(lang, enEntry.raw, raw);
      if (facts.length > 0) {
        pageProblems.push(
          `other facts than the English page (look in the code which is true, then correct the other): ${facts.slice(0, 8).join("; ")}${facts.length > 8 ? ` ... (+${facts.length - 8})` : ""}`,
        );
      }

      const badScript = findForbiddenScript(
        lang,
        info.prose,
        enEntry.info.prose,
      );
      if (badScript) {
        pageProblems.push(`unexpected ${badScript} script in ${lang} prose`);
      }

      // Check whether the page is an untranslated English copy or partially drifted.
      const sharedSentences = info.sentences.filter((s) => {
        return enEntry.sentenceSet.has(s);
      }).length;
      const share =
        info.sentences.length > 0
          ? sharedSentences / info.sentences.length
          : raw.trim() === enEntry.raw.trim()
            ? 1
            : 0;
      const isUntranslatedCopy =
        raw === enEntry.raw ||
        raw.includes(UNTRANSLATED_MARKER) ||
        share > ENGLISH_COPY_SHARE;

      if (isUntranslatedCopy) {
        if (knownUntranslated.has(rel)) {
          stillUntranslatedKnown.add(rel);
        } else {
          pageProblems.push(
            `untranslated English copy (${Math.round(share * 100)}% identical sentences${raw.includes(UNTRANSLATED_MARKER) ? ", has TODO(i18n)" : ""})`,
          );
        }
      } else if (
        info.sentences.length >= PARTIAL_MIN_SENTENCES &&
        share > PARTIAL_ENGLISH_SHARE
      ) {
        pageProblems.push(
          `partially untranslated (${sharedSentences}/${info.sentences.length} = ${Math.round(share * 100)}% verbatim English sentences)`,
        );
      }

      if (!isUntranslatedCopy) {
        const inEnglish = sentencesLeftInEnglish(
          enEntry.raw,
          raw,
          info.generatedRestLine,
        ).filter(({ sentence }) => {
          const entry = staysEnglish.find(({ page, sentences }) => {
            return page === rel && sentences.test(sentence);
          });
          if (entry) {
            stillEnglish.add(entry);
          }
          return !entry;
        });
        if (inEnglish.length > 0) {
          const named = inEnglish.slice(0, 8).map(({ line, sentence }) => {
            return `line ${line} "${sentence}"`;
          });
          pageProblems.push(
            `left in English (translate it, or say in STAYS_ENGLISH, Scripts/I18n/DocsEnglish.js, why it stays): ${named.join("; ")}${inEnglish.length > 8 ? ` ... (+${inEnglish.length - 8})` : ""}`,
          );
        }
      }

      if (pageProblems.length > 0) {
        errors.push(`Docs ${lang}/${rel}: ${pageProblems.join("; ")}`);
      }
    }
  }

  // Shrinking ratchet: if any page in KNOWN_UNTRANSLATED_DOCS_PAGES is now translated
  // in every language, tell the author to delete it from the baseline!
  for (const listedPage of knownUntranslated) {
    if (enFileSet.has(listedPage) && !stillUntranslatedKnown.has(listedPage)) {
      errors.push(
        `Docs ratchet: '${listedPage}' is now translated in every language — remove it from KNOWN_UNTRANSLATED_DOCS_PAGES in Scripts/I18n/ValidateLocales.js`,
      );
    }
  }
  for (const entry of staysEnglish) {
    if (enFileSet.has(entry.page) && !stillEnglish.has(entry)) {
      errors.push(
        `Docs: no translation of '${entry.page}' has a sentence like ${entry.sentences} in English any more — remove its entry from STAYS_ENGLISH in Scripts/I18n/DocsEnglish.js`,
      );
    }
  }

  return { errors, checkedPages };
}

// --- API Reference template sync & HTML markup draw safety ---

function holdsOnlyMarkup(text) {
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === "<" || ch === "&") {
      if (!MARKUP_AT_START.test(text.slice(i))) {
        return false;
      }
    }
  }
  return true;
}

function resolveTemplateKeyPatterns(expression, allEnglishKeys) {
  const parts = expression.split(/\s*\+\s*/);
  const segments = parts.map((part) => {
    const trimmed = part.trim();
    if (
      (trimmed.startsWith("'") && trimmed.endsWith("'")) ||
      (trimmed.startsWith('"') && trimmed.endsWith('"'))
    ) {
      return { literal: trimmed.slice(1, -1) };
    }
    return { wildcard: true };
  });

  // Match keys without constructing dynamic RegExp (avoids regex-escape hazards).
  return allEnglishKeys.filter((key) => {
    let cursor = 0;
    for (let i = 0; i < segments.length; i++) {
      const seg = segments[i];
      if (seg.literal !== undefined) {
        if (!key.startsWith(seg.literal, cursor)) {
          return false;
        }
        cursor += seg.literal.length;
      } else {
        const nextSeg = segments[i + 1];
        if (!nextSeg || nextSeg.literal === undefined) {
          // Single key segment without dots.
          const dotAt = key.indexOf(".", cursor);
          if (dotAt !== -1 || cursor >= key.length) {
            return false;
          }
          cursor = key.length;
        } else {
          const nextIdx = key.indexOf(nextSeg.literal, cursor);
          if (nextIdx <= cursor) {
            return false;
          }
          const segmentText = key.slice(cursor, nextIdx);
          if (segmentText.includes(".")) {
            return false;
          }
          cursor = nextIdx;
        }
      }
    }
    return cursor === key.length;
  });
}

function validateApiReferenceTranslations(repoRoot) {
  const errors = [];
  const apiRoot = path.join(repoRoot, "packages/App/FeatureSet/APIReference");
  const localesDir = path.join(apiRoot, "Locales");
  const viewsDir = path.join(apiRoot, "views");

  const enPath = path.join(localesDir, "en.json");
  if (!fs.existsSync(enPath)) {
    errors.push(`APIReference: missing ${enPath}`);
    return { errors, checkedDraws: 0 };
  }

  const allLocales = ["en", ...DOCS_TRANSLATED_LOCALES].map((code) => {
    const flat = flatten(
      JSON.parse(
        fs.readFileSync(path.join(localesDir, `${code}.json`), "utf8"),
      ),
      "",
      {},
    );
    const byDot = new Map();
    for (const [k, v] of Object.entries(flat)) {
      byDot.set(formatKey(k), v);
    }
    return { code, strings: byDot };
  });

  const englishMap = allLocales[0].strings;
  const allEnglishKeys = [...englishMap.keys()];

  // 1. Verify all literal t('...') calls in views & TS files resolve in en.json.
  const sourceFiles = [
    ...walkFiles(viewsDir, (_f, name) => {
      return name.endsWith(".ejs");
    }),
    ...walkFiles(path.join(apiRoot, "Utils"), (_f, name) => {
      return name.endsWith(".ts");
    }),
    ...walkFiles(path.join(apiRoot, "Service"), (_f, name) => {
      return name.endsWith(".ts");
    }),
    path.join(apiRoot, "Index.ts"),
  ].filter((f) => {
    return fs.existsSync(f);
  });

  const missingKeys = [];
  for (const file of sourceFiles) {
    const src = fs.readFileSync(file, "utf8");
    for (const match of src.matchAll(
      /\bt\(\s*["']((?:ui|pages)\.[^"']+)["']\s*[,)]/g,
    )) {
      if (!englishMap.has(match[1])) {
        missingKeys.push(`${path.relative(apiRoot, file)}: ${match[1]}`);
      }
    }
  }

  // Dynamic keys from MasterAdminApis.ts & ModelEndpoints.ts.
  const masterApisPath = path.join(apiRoot, "Service/MasterAdminApis.ts");
  if (fs.existsSync(masterApisPath)) {
    const src = fs.readFileSync(masterApisPath, "utf8");
    for (const match of src.matchAll(/\bkey:\s*["']([^"']+)["']/g)) {
      const k = `pages.masterAdminApis.${match[1]}Desc`;
      if (!englishMap.has(k)) {
        missingKeys.push(`Service/MasterAdminApis.ts: ${k}`);
      }
    }
  }

  const modelEndpointsPath = path.join(apiRoot, "Utils/ModelEndpoints.ts");
  if (fs.existsSync(modelEndpointsPath)) {
    const src = fs.readFileSync(modelEndpointsPath, "utf8");
    for (const match of src.matchAll(
      /\b(?:headingKey|introKey|idDescriptionKey|descriptionKey|requestTitleKey):\s*["']([^"']+)["']/g,
    )) {
      const k = `pages.modelEndpoints.${match[1]}`;
      if (!englishMap.has(k)) {
        missingKeys.push(`Utils/ModelEndpoints.ts: ${k}`);
      }
    }
  }

  if (missingKeys.length > 0) {
    errors.push(
      `APIReference undefined locale keys (${missingKeys.length}): ${missingKeys.slice(0, 8).join(" | ")}`,
    );
  }

  // 2. EJS raw (<%-) vs escaped (<%=) markup draw safety across all 17 locales.
  const outputTagRe = /<%([=-])([\s\S]*?)[-_]?%>/g;
  const translateCallRe =
    /^t\(\s*((?:'[^']*'|"[^"]*"|[\w.]+)(?:\s*\+\s*(?:'[^']*'|"[^"]*"|[\w.]+))*)\s*[,)]/;
  const drawnElsewhereRe = /\binclude\(|JSON\.stringify\(/;

  const escapedMarkup = [];
  const unsafeRawText = [];
  let checkedDraws = 0;

  const ejsFiles = walkFiles(viewsDir, (_f, name) => {
    return name.endsWith(".ejs");
  });
  for (const file of ejsFiles) {
    const rel = path.relative(viewsDir, file);
    const src = fs.readFileSync(file, "utf8");

    for (const tag of src.matchAll(outputTagRe)) {
      const isRaw = tag[1] === "-";
      const expr = tag[2];
      if (drawnElsewhereRe.test(expr)) {
        continue;
      }

      for (const call of expr.matchAll(/\bt\(/g)) {
        const keyMatch = expr.slice(call.index).match(translateCallRe);
        if (!keyMatch) {
          continue;
        }
        const matchedKeys = resolveTemplateKeyPatterns(
          keyMatch[1],
          allEnglishKeys,
        );
        const line = src.slice(0, tag.index).split("\n").length;
        checkedDraws++;

        for (const key of matchedKeys) {
          for (const { code, strings } of allLocales) {
            const val = strings.get(key) || "";
            if (!isRaw && TAG_IN_STRING.test(val)) {
              escapedMarkup.push(`${rel}:${line} ${key} (${code})`);
            } else if (isRaw && !holdsOnlyMarkup(val)) {
              unsafeRawText.push(`${rel}:${line} ${key} (${code})`);
            }
          }
        }
      }
    }
  }

  if (escapedMarkup.length > 0) {
    errors.push(
      `APIReference HTML tags drawn escaped with <%= (${escapedMarkup.length}): ${escapedMarkup.slice(0, 6).join(" | ")}`,
    );
  }
  if (unsafeRawText.length > 0) {
    errors.push(
      `APIReference raw <%- string holds bare < or & (${unsafeRawText.length}): ${unsafeRawText.slice(0, 6).join(" | ")}`,
    );
  }

  return { errors, checkedDraws };
}

// --- Dashboard SetupGuide DocumentationTranslations ---

function validateSetupGuideTranslations(repoRoot) {
  const errors = [];
  const pagesDir = path.join(
    repoRoot,
    "packages/App/FeatureSet/Dashboard/src/Pages",
  );
  if (!fs.existsSync(pagesDir)) {
    return { errors, checkedGuides: 0 };
  }

  const expectedLangs = [...LOCALES].sort();
  const guideDirs = fs
    .readdirSync(pagesDir, { withFileTypes: true })
    .filter((entry) => {
      return (
        entry.isDirectory() &&
        fs.existsSync(
          path.join(pagesDir, entry.name, "DocumentationTranslations"),
        )
      );
    })
    .map((entry) => {
      return entry.name;
    })
    .sort();

  for (const product of guideDirs) {
    const dtDir = path.join(pagesDir, product, "DocumentationTranslations");
    const files = fs
      .readdirSync(dtDir)
      .filter((f) => {
        return f.endsWith(".ts");
      })
      .map((f) => {
        return f.slice(0, -3);
      })
      .sort();

    const missing = expectedLangs.filter((l) => {
      return !files.includes(l);
    });
    const extra = files.filter((l) => {
      return !expectedLangs.includes(l);
    });
    if (missing.length > 0 || extra.length > 0) {
      errors.push(
        `SetupGuide ${product}/DocumentationTranslations: missing=[${missing.join(",")}] extra=[${extra.join(",")}]`,
      );
    }

    for (const lang of files) {
      if (!expectedLangs.includes(lang)) {
        continue;
      }
      const content = fs.readFileSync(path.join(dtDir, `${lang}.ts`), "utf8");
      const problems = [];
      if (hasControlOrReplacementChar(content)) {
        problems.push("control character or U+FFFD mojibake");
      }
      if (content.includes(UNTRANSLATED_MARKER)) {
        problems.push("contains TODO(i18n)");
      }
      if (TRANSLITERATED_ONEUPTIME.test(content)) {
        problems.push("transliterated 'OneUptime' brand name");
      }
      const badScript = findForbiddenScript(lang, content, "");
      if (badScript) {
        problems.push(`unexpected ${badScript} script in ${lang}`);
      }
      if (problems.length > 0) {
        errors.push(
          `SetupGuide ${product}/DocumentationTranslations/${lang}.ts: ${problems.join("; ")}`,
        );
      }
    }
  }

  return { errors, checkedGuides: guideDirs.length };
}

function validateAll({ repoRoot = REPO_ROOT, only = null } = {}) {
  const scopes = only
    ? new Set(
        only
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean),
      )
    : new Set([
        "locales",
        "frontend-keys",
        "docs",
        "api-reference",
        "setup-guides",
      ]);

  const errors = [];
  const stats = {};

  if (scopes.has("locales")) {
    const res = validateAllLocales(repoRoot);
    errors.push(...res.errors);
    stats.totalUntranslated = res.totalUntranslated;
  }
  if (scopes.has("frontend-keys")) {
    const res = validateFrontendNestedKeys(repoRoot);
    errors.push(...res.errors);
    stats.frontendNestedCalls = res.checkedCalls;
  }
  if (scopes.has("docs")) {
    const res = validateDocsTranslations(repoRoot);
    errors.push(...res.errors);
    stats.docsPagesChecked = res.checkedPages;
  }
  if (scopes.has("api-reference")) {
    const res = validateApiReferenceTranslations(repoRoot);
    errors.push(...res.errors);
    stats.apiReferenceDraws = res.checkedDraws;
  }
  if (scopes.has("setup-guides")) {
    const res = validateSetupGuideTranslations(repoRoot);
    errors.push(...res.errors);
    stats.setupGuidesChecked = res.checkedGuides;
  }

  return {
    ok: errors.length === 0,
    errors,
    stats,
  };
}

function parseCliArgs(argv) {
  let only = null;
  let asJson = false;
  for (const arg of argv) {
    if (arg.startsWith("--only=")) {
      only = arg.slice("--only=".length);
    } else if (arg === "--json") {
      asJson = true;
    }
  }
  return { only, asJson };
}

function main() {
  const { only, asJson } = parseCliArgs(process.argv.slice(2));
  const started = Date.now();
  const result = validateAll({ repoRoot: REPO_ROOT, only });
  const elapsedMs = Date.now() - started;

  if (asJson) {
    process.stdout.write(
      `${JSON.stringify({ ...result, elapsedMs }, null, 2)}\n`,
    );
    process.exit(result.ok ? 0 : 1);
  }

  for (const err of result.errors) {
    console.error(`✗ ${err}`);
  }

  const summaryParts = [];
  if (result.stats.totalUntranslated !== undefined) {
    summaryParts.push(
      `info: ${result.stats.totalUntranslated} locale values identical to English (loanwords/brands/tracked baseline)`,
    );
  }
  if (result.stats.frontendNestedCalls !== undefined) {
    summaryParts.push(
      `${result.stats.frontendNestedCalls} frontend nested keys`,
    );
  }
  if (result.stats.docsPagesChecked !== undefined) {
    summaryParts.push(`${result.stats.docsPagesChecked} docs translations`);
  }
  if (result.stats.apiReferenceDraws !== undefined) {
    summaryParts.push(`${result.stats.apiReferenceDraws} API Reference draws`);
  }
  if (result.stats.setupGuidesChecked !== undefined) {
    summaryParts.push(`${result.stats.setupGuidesChecked} setup guides`);
  }

  console.error(
    `\ni18n translation sync check: ${result.ok ? "passed" : "FAILED"} (${elapsedMs}ms) — ${summaryParts.join(", ")}.`,
  );
  process.exit(result.ok ? 0 : 1);
}

if (require.main === module) {
  main();
}

module.exports = {
  LOCALE_DIRS,
  LOCALES,
  NOT_IN_DOCS,
  DOCS_DIRS,
  DOCS_TRANSLATED_LOCALES,
  KNOWN_UNTRANSLATED_DOCS_PAGES,
  GENERATED_REST_MARKER,
  PLACEHOLDER_OR_UNCLOSED,
  localesOf,
  flatten,
  firstOrderDifference,
  extractPlaceholders,
  placeholderSet,
  normalizedHtmlTags,
  extractHrefs,
  isExampleUrl,
  extractNonExampleUrls,
  findForbiddenScript,
  hasControlOrReplacementChar,
  validateStringPair,
  validateLocaleDirectory,
  validateAllLocales,
  validateFrontendNestedKeys,
  analyzeDocsMarkdown,
  validateDocsTranslations,
  holdsOnlyMarkup,
  resolveTemplateKeyPatterns,
  validateApiReferenceTranslations,
  validateSetupGuideTranslations,
  validateAll,
  parseCliArgs,
};
