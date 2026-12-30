"use strict";

/*
 * Unit and fixture tests for Scripts/I18n/ValidateLocales.js.
 *
 * Exercises every sync and mistranslation rule with both passing fixtures and
 * planted failures across all five translated surfaces:
 *   1. All 8 JSON locale sets (keys, order, formatting, placeholders, HTML/hrefs,
 *      URLs, Markdown links, inline code, env vars, bold balance, scripts,
 *      control chars/mojibake, TODO(i18n), raw key leaks, brand transliteration,
 *      untranslated prose, and Dashboard progress baseline ratchet)
 *   2. Frontend nested t("a.b...") key sync
 *   3. Docs Markdown sync & translation quality (Nav, Views, Content/en, all 16
 *      languages, shape parity, callouts, links, placeholders, untranslated
 *      copy ratchet, sentences left in English and the list of those that
 *      stay, partial drift, prose guards, the part of a page a generator
 *      writes in English in every language)
 *   4. API Reference template key sync & raw/escaped HTML draw safety
 *   5. Dashboard SetupGuide DocumentationTranslations completeness & quality
 *
 * Run: npm run test-i18n-validator  (node --test Scripts/I18n/Tests/)
 */

const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { describe, test } = require("node:test");

const {
  DOCS_TRANSLATED_LOCALES,
  GENERATED_REST_MARKER,
  LOCALES,
  analyzeDocsMarkdown,
  extractPlaceholders,
  firstOrderDifference,
  holdsOnlyMarkup,
  parseCliArgs,
  resolveTemplateKeyPatterns,
  validateApiReferenceTranslations,
  validateDocsTranslations,
  validateFrontendNestedKeys,
  validateLocaleDirectory,
  validateSetupGuideTranslations,
  validateStringPair,
} = require("../ValidateLocales");

const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");

function withTempDir(fn) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "i18n-validate-test-"));
  try {
    return fn(dir);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function writeJson(filePath, data) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, `${JSON.stringify(data, null, 2)}\n`, "utf8");
}

function writeText(filePath, text) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, text, "utf8");
}

describe("extractPlaceholders", () => {
  test("extracts valid {{placeholders}} and flags malformed or unclosed braces", () => {
    const clean = extractPlaceholders("Hello {{user}}, {{count}} alerts");
    assert.deepEqual([...clean.valid], ["{{count}}", "{{user}}"]);
    assert.deepEqual(clean.malformed, []);

    const unclosed = extractPlaceholders("Hello {{user");
    assert.equal(unclosed.valid.size, 0);
    assert.ok(unclosed.malformed.length > 0);

    const strayClose = extractPlaceholders("Hello {{user}} }}");
    assert.ok(strayClose.malformed.includes("stray-double-brace"));

    const empty = extractPlaceholders("Hello {{}}");
    assert.ok(empty.malformed.length > 0);
  });
});

describe("firstOrderDifference", () => {
  test("passes matching order and names top-level or nested order drift", () => {
    const en = { a: "A", group: { first: "1", second: "2" }, b: "B" };
    assert.equal(
      firstOrderDifference(
        { a: "A", group: { first: "1", second: "2" }, b: "B" },
        en,
      ),
      null,
    );
    assert.equal(
      firstOrderDifference(
        { a: "A", group: { second: "2", first: "1" }, b: "B" },
        en,
      ),
      "group > second where en.json has group > first",
    );
    assert.equal(
      firstOrderDifference(
        { b: "B", a: "A", group: { first: "1", second: "2" } },
        en,
      ),
      "b where en.json has a",
    );
  });
});

describe("validateStringPair mistranslation guards", () => {
  test("passes well-formed translations with placeholders, HTML, URLs, backticks, env vars and bold", () => {
    const issues = validateStringPair({
      locale: "de",
      key: "pages\u0000intro",
      englishValue:
        'Use `kubectl logs` with <code>ONEUPTIME_API_KEY</code> and **{{count}}** items at <a href="https://oneuptime.com/docs">docs</a>.',
      localeValue:
        'Verwenden Sie `kubectl logs` mit <code>ONEUPTIME_API_KEY</code> und **{{count}}** Einträgen unter <a href="https://oneuptime.com/docs">Dokumentation</a>.',
      checkUntranslatedProse: true,
    });
    assert.deepEqual(issues, []);
  });

  test("catches empty, non-string, and broken/malformed/single-brace placeholders", () => {
    assert.equal(
      validateStringPair({
        locale: "de",
        key: "k",
        englishValue: "Save",
        localeValue: "   ",
      })[0].category,
      "empty",
    );
    assert.equal(
      validateStringPair({
        locale: "de",
        key: "k",
        englishValue: "Save",
        localeValue: { nested: "oops" },
      })[0].category,
      "not-a-string",
    );
    assert.equal(
      validateStringPair({
        locale: "es",
        key: "k",
        englishValue: "Hello {{name}}",
        localeValue: "Hola {{nombre}}",
      })[0].category,
      "placeholder-broken",
    );
    assert.equal(
      validateStringPair({
        locale: "de",
        key: "k",
        englishValue: "Hello {{name}}",
        localeValue: "Hallo {{name}} {{broken",
      })[0].category,
      "placeholder-malformed",
    );
    assert.equal(
      validateStringPair({
        locale: "fr",
        key: "k",
        englishValue: "Hello {{name}}",
        localeValue: "Bonjour {{name}} et {extra}",
      })[0].category,
      "placeholder-single-brace",
    );
  });

  test("lets a one form name its count or not, and holds it to every other placeholder", () => {
    // Russian's one form also serves 21 and 31, so it names the count.
    assert.deepEqual(
      validateStringPair({
        locale: "ru",
        key: "Show {{count}} more_one",
        englishValue: "Show 1 more",
        localeValue: "Показать ещё {{count}}",
      }),
      [],
    );
    // German's serves 1 alone, so it may leave the count out.
    assert.deepEqual(
      validateStringPair({
        locale: "de",
        key: "Show {{count}} more_one",
        englishValue: "Show {{count}} more",
        localeValue: "Eine weitere anzeigen",
      }),
      [],
    );
    assert.equal(
      validateStringPair({
        locale: "ru",
        key: "{{count}} schema migrations ran: {{names}}._one",
        englishValue: "A schema migration ran: {{names}}.",
        localeValue: "Выполнена {{count}} миграция схемы.",
      })[0].category,
      "placeholder-broken",
    );
    // Any other key still keeps its count as English does.
    assert.equal(
      validateStringPair({
        locale: "ru",
        key: "Show {{count}} more",
        englishValue: "Show {{count}} more",
        localeValue: "Показать ещё",
      })[0].category,
      "placeholder-broken",
    );
  });

  test("catches broken HTML tags, changed hrefs, URLs, Markdown links, inline code, env vars, and unbalanced bold", () => {
    assert.equal(
      validateStringPair({
        locale: "de",
        key: "k",
        englishValue: "Run <code>npm start</code> now.",
        localeValue: "Jetzt <code>npm start ausführen.",
      })[0].category,
      "html-tags-broken",
    );
    assert.equal(
      validateStringPair({
        locale: "fr",
        key: "k",
        englishValue: 'Open <a href="https://editor.swagger.io">editor</a>.',
        localeValue: 'Ouvrez <a href="https://editor.swagger.fr">éditeur</a>.',
      }).some((i) => {
        return i.category === "href-changed";
      }),
      true,
    );
    assert.equal(
      validateStringPair({
        locale: "de",
        key: "k",
        englishValue: "Visit https://oneuptime.com/status for updates.",
        localeValue: "Besuchen Sie https://oneuptime.de/status für Updates.",
      })[0].category,
      "url-changed",
    );
    // Example URLs are allowed to vary without false positives.
    assert.deepEqual(
      validateStringPair({
        locale: "de",
        key: "k",
        englishValue: "For example https://status.example.com/health.",
        localeValue: "Zum Beispiel https://status.beispiel.de/health.",
      }),
      [],
    );
    assert.equal(
      validateStringPair({
        locale: "de",
        key: "k",
        englishValue: "See [Incidents](/docs/incidents/index) for details.",
        localeValue:
          "Siehe [Vorfälle](/docs/vorfaelle/index) für weitere Details.",
      })[0].category,
      "markdown-link-changed",
    );
    assert.equal(
      validateStringPair({
        locale: "es",
        key: "k",
        englishValue: "Run `docker compose up -d` to start.",
        localeValue: "Ejecuta `docker componer up -d` para iniciar.",
      })[0].category,
      "inline-code-changed",
    );
    assert.equal(
      validateStringPair({
        locale: "fr",
        key: "k",
        englishValue: "Set ONEUPTIME_AI_ALLOW_WRITES to true.",
        localeValue: "Définissez ONEUPTIME_IA_AUTORISER_ECRITURES sur true.",
      })[0].category,
      "env-var-changed",
    );
    assert.equal(
      validateStringPair({
        locale: "de",
        key: "k",
        englishValue: "Click **Save changes** to continue.",
        localeValue: "Klicken Sie auf **Änderungen speichern um fortzufahren.",
      })[0].category,
      "unbalanced-bold",
    );
  });

  test("catches wrong scripts, mojibake, TODO(i18n), raw key leaks, brand transliteration, and untranslated prose", () => {
    assert.equal(
      validateStringPair({
        locale: "de",
        key: "k",
        englishValue: "Monitors",
        localeValue: "Мониторы",
      })[0].category,
      "wrong-script",
    );
    assert.equal(
      validateStringPair({
        locale: "ja",
        key: "k",
        englishValue: "Monitors",
        localeValue: "المراقبات",
      })[0].category,
      "wrong-script",
    );
    assert.equal(
      validateStringPair({
        locale: "fr",
        key: "k",
        englishValue: "Alert",
        localeValue: "Alerte\uFFFD",
      })[0].category,
      "control-or-mojibake",
    );
    assert.equal(
      validateStringPair({
        locale: "de",
        key: "k",
        englishValue: "Alert",
        localeValue: "TODO(i18n) Alert",
      })[0].category,
      "todo-marker",
    );
    assert.equal(
      validateStringPair({
        locale: "de",
        key: "pages\u0000errors\u0000intro",
        englishValue: "Learn how errors work.",
        localeValue: "pages.errors.intro",
      })[0].category,
      "raw-key-leak",
    );
    assert.equal(
      validateStringPair({
        locale: "fa",
        key: "k",
        englishValue: "OneUptime API guide",
        localeValue:
          "راهنمای API \u0648\u0627\u0646\u200C\u0622\u067E\u062A\u0627\u06CC\u0645",
      })[0].category,
      "brand-transliterated",
    );
    assert.equal(
      validateStringPair({
        locale: "de",
        key: "k",
        englishValue: "Manage all your monitors from one place.",
        localeValue: "Manage all your monitors from one place.",
        checkUntranslatedProse: true,
      })[0].category,
      "untranslated-prose",
    );
    // Allowlisted multi-word proper brand titles stay valid.
    assert.deepEqual(
      validateStringPair({
        locale: "ja",
        key: "k",
        englishValue: "Apple Calendar / Outlook",
        localeValue: "Apple Calendar / Outlook",
        checkUntranslatedProse: true,
      }),
      [],
    );
  });
});

describe("validateLocaleDirectory", () => {
  test("passes a clean directory and catches missing/extra keys, key order, formatting, BOM, CRLF, and stray files", () => {
    withTempDir((tmp) => {
      const dir = path.join(tmp, "Locales");
      writeJson(path.join(dir, "en.json"), {
        ui: { save: "Save", cancel: "Cancel" },
      });
      writeJson(path.join(dir, "de.json"), {
        ui: { save: "Speichern", cancel: "Abbrechen" },
      });

      const okRes = validateLocaleDirectory({
        name: "TestApp",
        dirPath: dir,
        locales: ["de"],
        repoRoot: tmp,
        checkDashboardRatchet: false,
        checkUntranslatedProse: true,
      });
      assert.deepEqual(okRes.errors, []);

      // Out-of-order keys in de.json
      writeJson(path.join(dir, "de.json"), {
        ui: { cancel: "Abbrechen", save: "Speichern" },
      });
      const orderRes = validateLocaleDirectory({
        name: "TestApp",
        dirPath: dir,
        locales: ["de"],
        repoRoot: tmp,
        checkDashboardRatchet: false,
        checkUntranslatedProse: true,
      });
      assert.ok(
        orderRes.errors.some((e) => {
          return e.includes("key-order");
        }),
      );

      // Unexpected extra locale file + CRLF formatting
      writeText(
        path.join(dir, "de.json"),
        '{\r\n  "ui": {\r\n    "save": "Speichern",\r\n    "cancel": "Abbrechen"\r\n  }\r\n}\r\n',
      );
      writeJson(path.join(dir, "xx.json"), {});
      const fmtRes = validateLocaleDirectory({
        name: "TestApp",
        dirPath: dir,
        locales: ["de"],
        repoRoot: tmp,
        checkDashboardRatchet: false,
        checkUntranslatedProse: true,
      });
      assert.ok(
        fmtRes.errors.some((e) => {
          return e.includes("unexpected locale file xx.json");
        }),
      );
      assert.ok(
        fmtRes.errors.some((e) => {
          return e.includes("CRLF line endings");
        }),
      );
    });
  });

  test("enforces Dashboard Progress baseline ratchet against lost translations and new sentences left in English", () => {
    withTempDir((tmp) => {
      const localesDir = path.join(
        tmp,
        "packages/App/FeatureSet/Dashboard/src/Locales",
      );
      const trackingDir = path.join(
        tmp,
        "packages/App/FeatureSet/Dashboard/i18n",
      );
      writeJson(path.join(localesDir, "en.json"), {
        Monitors: "Monitors",
        Incidents: "Incidents",
        Alerts: "Alerts",
      });
      writeJson(path.join(localesDir, "de.json"), {
        Monitors: "Monitore",
        Incidents: "Vorfälle",
        Alerts: "Alerts",
      });
      writeJson(path.join(trackingDir, "SameAsEnglish.json"), []);
      writeJson(path.join(trackingDir, "Progress/de.json"), {
        baseline: { untranslated: 1 },
        sameAsEnglish: [],
      });

      const okRes = validateLocaleDirectory({
        name: "Dashboard",
        dirPath: localesDir,
        locales: ["de"],
        repoRoot: tmp,
        checkDashboardRatchet: true,
        checkUntranslatedProse: false,
      });
      assert.deepEqual(okRes.errors, []);

      // Revert "Monitors" back to English -> regression = 1.
      writeJson(path.join(localesDir, "de.json"), {
        Monitors: "Monitors",
        Incidents: "Vorfälle",
        Alerts: "Alerts",
      });
      const regressed = validateLocaleDirectory({
        name: "Dashboard",
        dirPath: localesDir,
        locales: ["de"],
        repoRoot: tmp,
        checkDashboardRatchet: true,
        checkUntranslatedProse: false,
      });
      assert.ok(
        regressed.errors.some((e) => {
          return (
            e.includes("baseline-regression") &&
            e.includes("1 more untranslated than its baseline allows")
          );
        }),
      );

      // A new sentence: refused in English, and fine in German.
      writeJson(path.join(localesDir, "en.json"), {
        Monitors: "Monitors",
        Incidents: "Incidents",
        Alerts: "Alerts",
        Teams: "Teams",
      });
      for (const [teams, isRefused] of [
        ["Teams", true],
        ["Gruppen", false],
      ]) {
        writeJson(path.join(localesDir, "de.json"), {
          Monitors: "Monitore",
          Incidents: "Vorfälle",
          Alerts: "Alerts",
          Teams: teams,
        });
        const added = validateLocaleDirectory({
          name: "Dashboard",
          dirPath: localesDir,
          locales: ["de"],
          repoRoot: tmp,
          checkDashboardRatchet: true,
          checkUntranslatedProse: false,
        });
        assert.equal(added.errors.length > 0, isRefused, teams);
      }
    });
  });
});

describe("validateFrontendNestedKeys", () => {
  test("detects undefined dotted t() keys while ignoring comments and flat strings", () => {
    withTempDir((tmp) => {
      const srcDir = path.join(tmp, "packages/App/FeatureSet/Accounts/src");
      writeJson(path.join(srcDir, "Locales/en.json"), {
        login: { title: "Welcome back" },
      });
      writeText(
        path.join(srcDir, "Pages/Login.tsx"),
        [
          '// t("login.commentOnly")',
          '/* t("login.blockComment") */',
          'const a = t("login.title");',
          'const b = t("Save changes");',
        ].join("\n"),
      );

      const clean = validateFrontendNestedKeys(tmp);
      assert.deepEqual(clean.errors, []);
      assert.equal(clean.checkedCalls, 1);

      writeText(
        path.join(srcDir, "Pages/Login.tsx"),
        'const bad = t("login.missingHeading");\n',
      );
      const broken = validateFrontendNestedKeys(tmp);
      assert.equal(broken.errors.length, 1);
      assert.ok(broken.errors[0].includes("login.missingHeading"));
    });
  });
});

describe("validateDocsTranslations", () => {
  function createCleanDocsFixture(tmp) {
    const docsRoot = path.join(tmp, "packages/App/FeatureSet/Docs");
    writeText(
      path.join(docsRoot, "Utils/Nav.ts"),
      [
        'export const nav = [{ title: "Monitors", links: [{ title: "Website Monitor", url: "/docs/monitor/website" }] }];',
      ].join("\n"),
    );
    writeJson(path.join(docsRoot, "Locales/en.json"), {
      ui: { search: "Search" },
      navSections: {},
      navGroups: { Monitors: "Monitors" },
      navLinks: { "Website Monitor": "Website Monitor" },
    });
    writeText(
      path.join(docsRoot, "Views/Index.ejs"),
      '<div><%= t("ui.search") %></div>\n',
    );

    const enMd = [
      "# Website Monitor",
      "",
      "A website monitor checks that your web page loads reliably from probes around the world.",
      "",
      "> [!NOTE]",
      "> Configure at least two probe regions so single-region blips do not page your team.",
      "",
      ":::tabs",
      "@tab Docker Compose",
      "```bash",
      "docker compose up -d",
      "```",
      ":::",
      "",
      "Check {{ONEUPTIME_URL}} or see [Website Monitor](/docs/monitor/website).",
    ].join("\n");

    writeText(path.join(docsRoot, "Content/en/monitor/website.md"), enMd);

    for (const lang of DOCS_TRANSLATED_LOCALES) {
      const translatedMd = [
        `# Monitor ${lang}`,
        "",
        `[${lang}] Diese Seite beschreibt die Überwachung Ihrer Website aus allen weltweiten Regionen.`,
        "",
        "> [!NOTE]",
        `> [${lang}] Richten Sie mindestens zwei Regionen ein damit kurze Störungen keinen Alarm auslösen.`,
        "",
        ":::tabs",
        `@tab Docker Compose (${lang})`,
        "```bash",
        "docker compose up -d",
        "```",
        ":::",
        "",
        `[${lang}] Prüfen Sie {{ONEUPTIME_URL}} oder siehe [Monitor](/docs/monitor/website).`,
      ].join("\n");
      writeText(
        path.join(docsRoot, `Content/${lang}/monitor/website.md`),
        translatedMd,
      );
    }

    return { docsRoot, enMd };
  }

  test("passes a clean 16-language Docs fixture", () => {
    withTempDir((tmp) => {
      createCleanDocsFixture(tmp);
      const res = validateDocsTranslations(tmp, {
        knownUntranslated: new Set(),
      });
      assert.deepEqual(res.errors, []);
      assert.equal(res.checkedPages, DOCS_TRANSLATED_LOCALES.length);
    });
  });

  test("catches missing page, orphaned page, translated callout, heading/link/placeholder drift, wrong script, and untranslated English copy", () => {
    withTempDir((tmp) => {
      const { docsRoot, enMd } = createCleanDocsFixture(tmp);

      // Missing page in fr
      fs.rmSync(path.join(docsRoot, "Content/fr/monitor/website.md"));
      // Orphaned page in es
      writeText(
        path.join(docsRoot, "Content/es/monitor/orphan.md"),
        "# Huérfano\n",
      );
      // Translated callout [!HINWEIS] + drifted /docs link + wrong script in de
      writeText(
        path.join(docsRoot, "Content/de/monitor/website.md"),
        [
          "# Monitor de",
          "",
          "Diese Seite beschreibt die Überwachung Монитор Ihrer Website.",
          "",
          "> [!HINWEIS]",
          "> Richten Sie mindestens zwei Regionen ein damit kurze Störungen keinen Alarm auslösen.",
          "",
          ":::tabs",
          "@tab Docker Compose",
          "```yaml",
          "a: 1",
          "```",
          ":::",
          "",
          "Prüfen Sie {{WRONG_TOKEN}} oder siehe [Monitor](/docs/monitore/website).",
        ].join("\n"),
      );
      // Unlisted verbatim English copy in it
      writeText(path.join(docsRoot, "Content/it/monitor/website.md"), enMd);

      const res = validateDocsTranslations(tmp, {
        knownUntranslated: new Set(),
      });
      const joined = res.errors.join("\n");
      assert.ok(joined.includes("Docs fr: missing 1 translated page"));
      assert.ok(joined.includes("Docs es: 1 orphaned page"));
      assert.ok(
        joined.includes("invalid/translated callout marker(s): [!HINWEIS]"),
      );
      assert.ok(joined.includes("code fence languages drifted"));
      assert.ok(joined.includes("{{PLACEHOLDER}} mismatch"));
      assert.ok(joined.includes("internal /docs/... links drifted"));
      assert.ok(joined.includes("unexpected cyrillic script in de prose"));
      assert.ok(
        joined.includes(
          "Docs it/monitor/website.md: untranslated English copy",
        ),
      );
    });
  });

  test("catches a line whose translations keep what its English line said before, in every language", () => {
    withTempDir((tmp) => {
      const { docsRoot, enMd } = createCleanDocsFixture(tmp);
      writeText(
        path.join(docsRoot, "Content/en/monitor/website.md"),
        enMd.replace("at least two probe regions", "at least 5 probe regions"),
      );
      const res = validateDocsTranslations(tmp, {
        knownUntranslated: new Set(),
      });
      assert.deepEqual(
        res.errors,
        DOCS_TRANSLATED_LOCALES.map((lang) => {
          return `Docs ${lang}/monitor/website.md: other facts than the English page (look in the code which is true, then correct the other): line 6 leaves out 5`;
        }),
      );
    });
  });

  test("names the first eight of a page's lines with other facts, and counts the rest", () => {
    withTempDir((tmp) => {
      const { docsRoot, enMd } = createCleanDocsFixture(tmp);
      const added = (text) => {
        return `\n${Array.from({ length: 10 }, (_, index) => {
          return `- ${text} ${index}`;
        }).join("\n")}`;
      };
      writeText(
        path.join(docsRoot, "Content/en/monitor/website.md"),
        enMd + added("Port 8080 of server"),
      );
      for (const lang of DOCS_TRANSLATED_LOCALES) {
        const file = path.join(docsRoot, `Content/${lang}/monitor/website.md`);
        const port = lang === "nl" ? "9090" : "8080";
        writeText(
          file,
          fs.readFileSync(file, "utf8") + added(`${lang} Port ${port} Server`),
        );
      }
      const res = validateDocsTranslations(tmp, {
        knownUntranslated: new Set(),
      });
      assert.equal(res.errors.length, 1);
      assert.ok(res.errors[0].startsWith("Docs nl/monitor/website.md: "));
      assert.equal(
        res.errors[0].match(/leaves out 8080, says 9090/g).length,
        8,
      );
      assert.ok(res.errors[0].endsWith(" ... (+2)"));
    });
  });

  test("names each sentence a translation left in English, with its line", () => {
    withTempDir((tmp) => {
      const { docsRoot, enMd } = createCleanDocsFixture(tmp);
      const added = "\nThe key is shown only once. Copy it before you go on.";
      writeText(
        path.join(docsRoot, "Content/en/monitor/website.md"),
        enMd + added,
      );
      for (const lang of DOCS_TRANSLATED_LOCALES) {
        const file = path.join(docsRoot, `Content/${lang}/monitor/website.md`);
        writeText(
          file,
          fs.readFileSync(file, "utf8") +
            (lang === "sv"
              ? "\nNyckeln visas en gång. Copy it before you go on."
              : `\n[${lang}] Der Schlüssel erscheint nur einmal. Kopieren Sie ihn.`),
        );
      }
      const res = validateDocsTranslations(tmp, {
        knownUntranslated: new Set(),
      });
      assert.deepEqual(res.errors, [
        'Docs sv/monitor/website.md: left in English (translate it, or say in STAYS_ENGLISH, Scripts/I18n/DocsEnglish.js, why it stays): line 16 "Copy it before you go on"',
      ]);
    });
  });

  test("names the first eight sentences a page left in English, and counts the rest", () => {
    withTempDir((tmp) => {
      const { docsRoot, enMd } = createCleanDocsFixture(tmp);
      const added = Array.from({ length: 10 }, (_, index) => {
        return `\n| The file is read by server ${index} |`;
      }).join("");
      const inOwnWords = Array.from({ length: 10 }, (_, index) => {
        return `\n| Server ${index} liest die Datei |`;
      }).join("");
      writeText(
        path.join(docsRoot, "Content/en/monitor/website.md"),
        enMd + added,
      );
      for (const lang of DOCS_TRANSLATED_LOCALES) {
        const file = path.join(docsRoot, `Content/${lang}/monitor/website.md`);
        writeText(
          file,
          fs.readFileSync(file, "utf8") + (lang === "it" ? added : inOwnWords),
        );
      }
      const res = validateDocsTranslations(tmp, {
        knownUntranslated: new Set(),
      });
      assert.equal(res.errors.length, 1);
      assert.ok(res.errors[0].startsWith("Docs it/monitor/website.md: "));
      assert.equal(res.errors[0].match(/The file is read by/g).length, 8);
      assert.ok(res.errors[0].endsWith(" ... (+2)"));
    });
  });

  test("lets through a sentence the list keeps in English, on its page alone, and tells of an entry nobody needs", () => {
    withTempDir((tmp) => {
      const { docsRoot } = createCleanDocsFixture(tmp);
      const answer = "\nNo probe is free to check this address";
      for (const lang of ["en", ...DOCS_TRANSLATED_LOCALES]) {
        const file = path.join(docsRoot, `Content/${lang}/monitor/website.md`);
        writeText(file, fs.readFileSync(file, "utf8") + answer);
      }
      const errorsWith = (...staysEnglish) => {
        return validateDocsTranslations(tmp, {
          knownUntranslated: new Set(),
          staysEnglish,
        }).errors;
      };
      const entry = {
        page: "monitor/website.md",
        sentences: /^No probe is free/,
        why: "what the server answers, in English",
      };
      const inEveryLanguage = DOCS_TRANSLATED_LOCALES.length;

      assert.deepEqual(errorsWith(entry), []);
      assert.equal(errorsWith().length, inEveryLanguage);
      assert.equal(
        errorsWith({ ...entry, page: "monitor/other.md" }).length,
        inEveryLanguage,
      );
      assert.equal(
        errorsWith({ ...entry, sentences: /^Another answer/ }).length,
        inEveryLanguage + 1,
      );
      assert.deepEqual(
        errorsWith(entry, { ...entry, sentences: /^Another answer/ }),
        [
          "Docs: no translation of 'monitor/website.md' has a sentence like /^Another answer/ in English any more — remove its entry from STAYS_ENGLISH in Scripts/I18n/DocsEnglish.js",
        ],
      );

      // Once one language translates it, the others still need the entry.
      const file = path.join(docsRoot, "Content/ja/monitor/website.md");
      writeText(
        file,
        fs
          .readFileSync(file, "utf8")
          .replace(answer, "\nこのアドレスを確認できるプローブがありません"),
      );
      assert.deepEqual(errorsWith(entry), []);
    });
  });

  test("ratchet fails when a page in knownUntranslated is now translated", () => {
    withTempDir((tmp) => {
      createCleanDocsFixture(tmp);
      // Ratchet fails when a page in knownUntranslated is now translated
      const res = validateDocsTranslations(tmp, {
        knownUntranslated: new Set(["monitor/website.md"]),
      });
      assert.ok(
        res.errors.some((e) => {
          return e.includes(
            "Docs ratchet: 'monitor/website.md' is now translated",
          );
        }),
      );
    });
  });

  test("catches partial English drift, Nav.ts/Views mismatches, unclosed fences/containers, tab/screen drift, and transliterated brand in Docs", () => {
    withTempDir((tmp) => {
      const { docsRoot } = createCleanDocsFixture(tmp);

      // 1. Nav.ts title missing from Locales/en.json + Nav page missing from Content/en + Views undefined ui key.
      writeText(
        path.join(docsRoot, "Utils/Nav.ts"),
        'export const nav = [{ title: "Missing Group", links: [{ title: "Website Monitor", url: "/docs/monitor/website" }, { title: "Ghost Page", url: "/docs/monitor/ghost" }] }];\n',
      );
      writeText(
        path.join(docsRoot, "Views/Index.ejs"),
        '<div><%= t("ui.undefinedKey") %></div>\n',
      );

      // 2. Partial drift (2 of 4 sentences identical to English = 50% -> >25% & <=50%)
      const enFourSentences = [
        "# Website Monitor",
        "",
        "First sentence explains what website monitors check across regions.",
        "",
        "Second sentence describes how probes measure response status codes.",
        "",
        "Third sentence shows how alerts escalate when two regions fail.",
        "",
        "Fourth sentence links to incident timelines and status pages.",
        "",
        "![Screenshot alt text](screen:website-setup)",
      ].join("\n");
      writeText(
        path.join(docsRoot, "Content/en/monitor/website.md"),
        enFourSentences,
      );
      for (const lang of DOCS_TRANSLATED_LOCALES) {
        writeText(
          path.join(docsRoot, `Content/${lang}/monitor/website.md`),
          [
            `# Monitor ${lang}`,
            "",
            `[${lang}] Erster Satz beschreibt die weltweite Prüfung von Webseiten.`,
            "",
            `[${lang}] Zweiter Satz erklärt wie Sonden Antwortcodes auswerten.`,
            "",
            `[${lang}] Dritter Satz beschreibt Eskalationen bei Ausfällen.`,
            "",
            `[${lang}] Vierter Satz verweist auf Vorfälle und Statusseiten.`,
            "",
            `![Bildschirmfoto ${lang}](screen:website-setup)`,
          ].join("\n"),
        );
      }

      // Plant partial drift in nl (2/4 = 50% English sentences — right on boundary, not >50%, triggers partial drift >25%).
      writeText(
        path.join(docsRoot, "Content/nl/monitor/website.md"),
        [
          "# Website Monitor NL",
          "",
          "First sentence explains what website monitors check across regions.",
          "",
          "Second sentence describes how probes measure response status codes.",
          "",
          "[nl] Derde zin legt escalaties uit wanneer twee regio's falen.",
          "",
          "[nl] Vierde zin verwijst naar incidenten en statuspagina's.",
          "",
          "![Schermafbeelding nl](screen:website-setup)",
        ].join("\n"),
      );

      // Plant screen drift + unclosed container + unknown container in sv.
      writeText(
        path.join(docsRoot, "Content/sv/monitor/website.md"),
        [
          "# Monitor sv",
          "",
          "[sv] Första meningen beskriver hur webbövervakning fungerar globalt.",
          "",
          ":::bogus",
          "[sv] Andra meningen förklarar hur sonder kontrollerar svarstider.",
          "",
          "![Skärmbild sv](screen:wrong-shot)",
        ].join("\n"),
      );

      // Plant transliterated OneUptime in fa.
      writeText(
        path.join(docsRoot, "Content/fa/monitor/website.md"),
        [
          "# مانیتور وب‌سایت",
          "",
          "مانیتور وب‌سایت \u0648\u0627\u0646\u200C\u0622\u067E\u062A\u0627\u06CC\u0645 بارگذاری صفحات را در سراسر جهان بررسی می‌کند.",
          "",
          "![تصویر صفحه](screen:website-setup)",
        ].join("\n"),
      );

      const res = validateDocsTranslations(tmp, {
        knownUntranslated: new Set(),
      });
      const joined = res.errors.join("\n");
      assert.ok(
        joined.includes("Docs Nav.ts titles missing from Docs/Locales/en.json"),
      );
      assert.ok(
        joined.includes("Docs Nav.ts lists pages missing from Content/en"),
      );
      assert.ok(joined.includes("Docs Views reference undefined locale keys"));
      assert.ok(
        joined.includes("Docs nl/monitor/website.md: partially untranslated"),
      );
      assert.ok(joined.includes("unknown container(s): bogus"));
      assert.ok(joined.includes("unclosed ::: container"));
      assert.ok(joined.includes("screen: images drifted"));
      assert.ok(joined.includes("transliterated 'OneUptime' brand name"));
    });
  });

  test("analyzeDocsMarkdown ignores code fences for headings and prose", () => {
    const analyzed = analyzeDocsMarkdown(
      [
        "# Title",
        "```bash",
        "# shell comment should not count as heading",
        "echo 'This sentence inside code is not prose at all'",
        "```",
        "## Real Section",
      ].join("\n"),
    );
    assert.equal(analyzed.headings, "1,2");
    assert.deepEqual(analyzed.sentences, []);
    assert.equal(analyzed.unclosedFence, false);
  });

  /*
   * The settings reference: an opening written by hand and translated, then
   * the line below which npm run generate-settings writes each group's
   * table, its heading the group's English title in every language.
   */
  const GENERATOR_LINE =
    "<!-- Everything below is made by npm run generate-settings from Scripts/Settings/Config/Settings/: change it there. -->";

  function generatedRest() {
    return [
      GENERATOR_LINE,
      "",
      "## Status pages, dashboards and forms on custom domains",
      "",
      "| Setting | What it is for | Value | Default | Helm value | A change needs |",
      "| --- | --- | --- | --- | --- | --- |",
      "| `STATUS_PAGE_CNAME_RECORD` | The host a custom domain's CNAME points at. | text |  | `statusPage.cnameRecord` | npm start / helm upgrade |",
      "",
      "## Update checks, and what OneUptime sends about itself",
      "",
      "## OneUptime Cloud only: billing, plans, analytics and marketplaces",
      "",
      "## Set by OneUptime for each container",
    ].join("\n");
  }

  function writeSettingsReference(docsRoot, lang, opening) {
    writeText(
      path.join(docsRoot, `Content/${lang}/self-hosted/settings-reference.md`),
      [...opening, "", generatedRest(), ""].join("\n"),
    );
  }

  // The clean fixture, its navigation listing the settings reference too.
  function createFixtureWithSettingsReference(tmp) {
    const fixture = createCleanDocsFixture(tmp);
    writeText(
      path.join(fixture.docsRoot, "Utils/Nav.ts"),
      'export const nav = [{ title: "Monitors", links: [{ title: "Website Monitor", url: "/docs/monitor/website" }, { title: "Settings Reference", url: "/docs/self-hosted/settings-reference" }] }];\n',
    );
    writeJson(path.join(fixture.docsRoot, "Locales/en.json"), {
      ui: { search: "Search" },
      navSections: {},
      navGroups: { Monitors: "Monitors" },
      navLinks: {
        "Website Monitor": "Website Monitor",
        "Settings Reference": "Settings Reference",
      },
    });
    writeSettingsReference(fixture.docsRoot, "en", ENGLISH_OPENING);
    for (const lang of DOCS_TRANSLATED_LOCALES) {
      writeSettingsReference(fixture.docsRoot, lang, translatedOpening(lang));
    }
    return fixture;
  }

  const ENGLISH_OPENING = [
    "# Settings Reference",
    "",
    "Every setting OneUptime reads: what it is for, the values it takes, and its default.",
    "",
    "On Docker Compose a setting goes in the configuration file of your server.",
    "",
    "On Kubernetes it goes in the Helm chart's value named in the table below.",
    "",
    "A self-hosted server needs none of the settings of the cloud's own groups.",
  ];

  function translatedOpening(lang) {
    return [
      `# Einstellungsreferenz ${lang}`,
      "",
      `[${lang}] Jede Einstellung, die OneUptime liest: wofür sie da ist und ihr Standardwert.`,
      "",
      `[${lang}] Unter Docker Compose steht eine Einstellung in der Konfigurationsdatei.`,
      "",
      `[${lang}] Unter Kubernetes steht sie im Wert des Helm-Charts aus der Tabelle.`,
      "",
      `[${lang}] Ein selbst gehosteter Server braucht keine Einstellung der Cloud-Gruppen.`,
    ];
  }

  test("analyzeDocsMarkdown reads a page's sentences only above the line a generator writes the rest from", () => {
    const analyzed = analyzeDocsMarkdown(
      [...ENGLISH_OPENING, "", generatedRest(), ""].join("\n"),
    );

    assert.equal(analyzed.generatedRestMarker, GENERATOR_LINE);
    assert.equal(analyzed.generatedRestLine, ENGLISH_OPENING.length + 2);
    assert.deepEqual(
      analyzed.sentences,
      ENGLISH_OPENING.filter((line) => {
        return line.length > 0 && !line.startsWith("# ");
      }),
    );
    // The generated part's headings still count for the page's shape.
    assert.equal(analyzed.headings, "1,2,2,2,2");
    // A page with no such line is read whole, as before.
    assert.equal(
      analyzeDocsMarkdown(ENGLISH_OPENING.join("\n")).generatedRestMarker,
      "",
    );
    // A comment that names no generator is no such line.
    assert.equal(
      analyzeDocsMarkdown(
        "# Title\n\n<!-- Everything below is written by hand. -->\n\nThis sentence is prose like any other.",
      ).sentences.length,
      1,
    );
  });

  test("passes a settings reference whose generated tables are English in every language, and still catches an English opening", () => {
    withTempDir((tmp) => {
      const { docsRoot } = createFixtureWithSettingsReference(tmp);

      const clean = validateDocsTranslations(tmp, {
        knownUntranslated: new Set(),
        staysEnglish: [],
      });
      assert.deepEqual(clean.errors, []);

      // An opening left in English is still English left untranslated.
      writeSettingsReference(docsRoot, "it", ENGLISH_OPENING);
      const res = validateDocsTranslations(tmp, {
        knownUntranslated: new Set(),
      });
      assert.ok(
        res.errors
          .join("\n")
          .includes(
            "Docs it/self-hosted/settings-reference.md: untranslated English copy",
          ),
      );
    });
  });

  test("catches a generator's line a translation moved, dropped or added, so English cannot hide below one", () => {
    withTempDir((tmp) => {
      const { docsRoot, enMd } = createFixtureWithSettingsReference(tmp);

      // de puts the line above its opening, which it leaves in English.
      writeText(
        path.join(docsRoot, "Content/de/self-hosted/settings-reference.md"),
        [
          "# Einstellungsreferenz",
          "",
          GENERATOR_LINE,
          ...ENGLISH_OPENING.slice(1),
        ].join("\n"),
      );
      // fr drops it.
      writeText(
        path.join(docsRoot, "Content/fr/self-hosted/settings-reference.md"),
        translatedOpening("fr").join("\n"),
      );
      // es adds one to a page whose English has none, over its English copy.
      writeText(
        path.join(docsRoot, "Content/es/monitor/website.md"),
        [
          enMd.split("\n")[0],
          GENERATOR_LINE,
          ...enMd.split("\n").slice(1),
        ].join("\n"),
      );

      const res = validateDocsTranslations(tmp, {
        knownUntranslated: new Set(),
      });
      const joined = res.errors.join("\n");
      assert.match(
        joined,
        /Docs de\/self-hosted\/settings-reference\.md: .*generator's line drifted from English/,
      );
      assert.match(
        joined,
        /Docs fr\/self-hosted\/settings-reference\.md: .*generator's line drifted from English/,
      );
      assert.match(
        joined,
        /Docs es\/monitor\/website\.md: .*generator's line drifted from English/,
      );
    });
  });
});

describe("validateApiReferenceTranslations", () => {
  test("catches undefined keys, HTML tags drawn escaped with <%=, and bare < or & in raw <%-", () => {
    withTempDir((tmp) => {
      const apiRoot = path.join(tmp, "packages/App/FeatureSet/APIReference");
      const baseLocale = {
        ui: { title: "Title" },
        pages: {
          intro: {
            plain: "Plain text",
            rich: "Use <code>kubectl logs</code> now.",
          },
          masterAdminApis: {
            logsDesc: "Inspect logs.",
          },
        },
      };

      for (const code of ["en", ...DOCS_TRANSLATED_LOCALES]) {
        writeJson(path.join(apiRoot, `Locales/${code}.json`), baseLocale);
      }

      writeText(
        path.join(apiRoot, "views/main/intro.ejs"),
        [
          "<p><%= t('pages.intro.plain') %></p>",
          "<p><%- t('pages.intro.rich') %></p>",
        ].join("\n"),
      );
      writeText(
        path.join(apiRoot, "Service/MasterAdminApis.ts"),
        'export const apis = [{ key: "logs" }];\n',
      );

      const clean = validateApiReferenceTranslations(tmp);
      assert.deepEqual(clean.errors, []);
      assert.equal(clean.checkedDraws, 2);

      // Plant escaped HTML draw (<%= on rich) + bare <name> in raw (<%- on plain) + missing key.
      writeText(
        path.join(apiRoot, "views/main/intro.ejs"),
        [
          "<p><%- t('pages.intro.plain') %></p>",
          "<p><%= t('pages.intro.rich') %></p>",
          "<p><%= t('pages.intro.doesNotExist') %></p>",
        ].join("\n"),
      );
      const brokenDe = JSON.parse(JSON.stringify(baseLocale));
      brokenDe.pages.intro.plain = "Replace <name> with yours";
      writeJson(path.join(apiRoot, "Locales/de.json"), brokenDe);

      const broken = validateApiReferenceTranslations(tmp);
      const joined = broken.errors.join("\n");
      assert.ok(joined.includes("APIReference undefined locale keys"));
      assert.ok(joined.includes("pages.intro.doesNotExist"));
      assert.ok(joined.includes("HTML tags drawn escaped with <%="));
      assert.ok(joined.includes("raw <%- string holds bare < or &"));
      assert.ok(joined.includes("pages.intro.plain (de)"));
    });
  });

  test("holdsOnlyMarkup and resolveTemplateKeyPatterns work on dynamic concatenation keys", () => {
    assert.equal(
      holdsOnlyMarkup(
        'Use <code>cmd</code> &amp; <a href="https://x.io">link</a>.',
      ),
      true,
    );
    assert.equal(holdsOnlyMarkup("Replace <name> here"), false);
    assert.equal(holdsOnlyMarkup("Jobs & queues"), false);

    assert.deepEqual(
      resolveTemplateKeyPatterns(
        "'pages.masterAdminApis.' + endpoint.key + 'Desc'",
        [
          "pages.masterAdminApis.logsDesc",
          "pages.masterAdminApis.doctorDesc",
          "pages.masterAdminApis.title",
        ],
      ),
      ["pages.masterAdminApis.logsDesc", "pages.masterAdminApis.doctorDesc"],
    );
  });
});

describe("validateSetupGuideTranslations", () => {
  test("passes a clean 17-language setup guide and catches missing language, wrong script, and transliterated brand", () => {
    withTempDir((tmp) => {
      const dtDir = path.join(
        tmp,
        "packages/App/FeatureSet/Dashboard/src/Pages/SampleProduct/DocumentationTranslations",
      );
      for (const lang of LOCALES) {
        writeText(
          path.join(dtDir, `${lang}.ts`),
          `export default { "Install": "Install (${lang})" };\n`,
        );
      }

      const clean = validateSetupGuideTranslations(tmp);
      assert.deepEqual(clean.errors, []);
      assert.equal(clean.checkedGuides, 1);

      // Remove ar.ts and plant Cyrillic in de.ts + transliterated brand in fa.ts.
      fs.rmSync(path.join(dtDir, "ar.ts"));
      writeText(
        path.join(dtDir, "de.ts"),
        'export default { "Install": "Установка" };\n',
      );
      writeText(
        path.join(dtDir, "fa.ts"),
        'export default { "Install": "\u0648\u0627\u0646\u200C\u0622\u067E\u062A\u0627\u06CC\u0645" };\n',
      );

      const broken = validateSetupGuideTranslations(tmp);
      const joined = broken.errors.join("\n");
      assert.ok(joined.includes("missing=[ar]"));
      assert.ok(joined.includes("unexpected cyrillic script in de"));
      assert.ok(joined.includes("transliterated 'OneUptime' brand name"));
    });
  });
});

describe("CLI options and live repository smoke check", () => {
  test("parseCliArgs reads --only and --json flags", () => {
    assert.deepEqual(parseCliArgs(["--only=docs,api-reference", "--json"]), {
      only: "docs,api-reference",
      asJson: true,
    });
  });

  test("CLI exits 0 and emits valid JSON for --only=api-reference --json", () => {
    const res = spawnSync(
      process.execPath,
      [
        path.join(REPO_ROOT, "Scripts/I18n/ValidateLocales.js"),
        "--only=api-reference",
        "--json",
      ],
      { cwd: REPO_ROOT, encoding: "utf8" },
    );
    assert.equal(res.status, 0, res.stderr);
    const parsed = JSON.parse(res.stdout);
    assert.equal(parsed.ok, true);
    assert.ok(parsed.stats.apiReferenceDraws > 300);
  });

  test("the settings reference is read down to the line npm run generate-settings writes its tables from, in every language", () => {
    const content = path.join(
      REPO_ROOT,
      "packages/App/FeatureSet/Docs/Content",
    );
    const page = "self-hosted/settings-reference.md";
    const englishRaw = fs.readFileSync(path.join(content, "en", page), "utf8");
    const english = analyzeDocsMarkdown(englishRaw);

    // The line SettingFiles.ts writes (REFERENCE_MARKER), which the validator knows.
    assert.match(english.generatedRestMarker, GENERATED_REST_MARKER);
    assert.ok(
      english.generatedRestMarker.includes("npm run generate-settings"),
    );

    // The generated groups' English titles, which are no sentence of any copy.
    const generatedHeadings = englishRaw
      .slice(englishRaw.indexOf(english.generatedRestMarker))
      .split("\n")
      .filter((line) => {
        return line.startsWith("## ");
      });
    assert.ok(generatedHeadings.length > 10);

    for (const lang of ["en", ...DOCS_TRANSLATED_LOCALES]) {
      const copy = analyzeDocsMarkdown(
        fs.readFileSync(path.join(content, lang, page), "utf8"),
      );
      assert.equal(copy.generatedRestMarker, english.generatedRestMarker, lang);
      assert.equal(copy.generatedRestLine, english.generatedRestLine, lang);
      assert.deepEqual(
        copy.sentences.filter((sentence) => {
          return generatedHeadings.includes(sentence);
        }),
        [],
        lang,
      );
    }
  });
});
