#!/usr/bin/env node
"use strict";

/*
 * Exports golden i18n translation fixtures directly from OneUptime's Node
 * `ServerTranslation.ts` and `EmailLanguage.ts` across all 18 server locales
 * for exact parity tests in `crates/ou-i18n`.
 */

const fs = require("fs");
const path = require("path");
const tsNode = require("ts-node");

const REPO_ROOT = path.resolve(__dirname, "../..");

tsNode.register({
  transpileOnly: true,
  project: path.join(REPO_ROOT, "packages/Common/tsconfig.json"),
});

const { getServerTranslator, getCodeTextTranslator } = require(
  path.join(REPO_ROOT, "packages/Common/Server/Utils/ServerTranslation.ts"),
);
const { toReaderLanguage, getReaderLanguageFromAcceptLanguage } = require(
  path.join(REPO_ROOT, "packages/Common/Types/ReaderLanguage.ts"),
);
const { getEmailLanguageVariables } = require(
  path.join(
    REPO_ROOT,
    "packages/App/FeatureSet/Notification/Utils/EmailLanguage.ts",
  ),
);

const LOCALES_DIR = path.join(REPO_ROOT, "packages/Common/Server/Locales");
const locales = fs
  .readdirSync(LOCALES_DIR)
  .filter((f) => f.endsWith(".json") && f !== "SameAsEnglish.json")
  .map((f) => f.replace(/\.json$/, ""))
  .sort();

const sampleKey = "Status";
const fallbackTemplateKey = "View {{resourceName}}";
const realTemplateKey =
  "A new announcement has been posted for {{statusPageName}}.";

const localeFixtures = locales.map((code) => {
  const tr = getServerTranslator(code, { readByAPerson: true });
  const plainTr = getCodeTextTranslator(code);
  return {
    locale: code,
    normalized: toReaderLanguage(code),
    sampleWord: tr.translateText(sampleKey),
    fallbackTemplate: tr.translateTemplate(fallbackTemplateKey, {
      resourceName: "API Gateway",
    }),
    templateWithValue: tr.translateTemplate(realTemplateKey, {
      statusPageName: "API Gateway",
    }),
    templateWithUrl: tr.translateTemplate(realTemplateKey, {
      statusPageName: "https://oneuptime.com",
    }),
    plainTemplate: plainTr.translateTemplate(realTemplateKey, {
      statusPageName: "API Gateway",
    }),
    emailVars: getEmailLanguageVariables(code),
  };
});

const acceptLanguageCases = [
  "de-DE,de;q=0.9,en;q=0.8",
  "zh-Hant-TW,zh;q=0.8",
  "zh-HK",
  "zh-CN,zh;q=0.9",
  "nb-NO,en;q=0.5",
  "nn;q=0.9",
  "fa-IR,en;q=0.5",
  "ar-SA,en;q=0.5",
  "*,fr;q=0.7",
  "tlh,xx;q=0.5",
].map((header) => ({
  header,
  resolved: getReaderLanguageFromAcceptLanguage(header),
}));

const payload = {
  localeCount: locales.length,
  locales,
  localeFixtures,
  acceptLanguageCases,
};

const outPath = path.join(
  REPO_ROOT,
  "rust/crates/ou-i18n/fixtures/golden_i18n.json",
);
fs.mkdirSync(path.dirname(outPath), { recursive: true });
fs.writeFileSync(outPath, `${JSON.stringify(payload, null, 2)}\n`, "utf8");
process.stdout.write(`Wrote ${outPath} (${payload.localeCount} locales)\n`);
