import {
  SECRET_PATTERNS,
  SECRET_SETTING_NAME_EXCEPTIONS,
  SECRET_SETTING_NAME_PATTERN,
  STATEMENT_SECRET_RULE_NAMES,
  SecretTextRule,
  getSecretTextPattern,
  getStatementSecretPatterns,
} from "../../../Server/Utils/SecretPatternRules";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * SecretPatterns.json (#12797): what every support bundle OneUptime writes
 * hides - the App's, `npm run doctor -- --bundle`'s and
 * `./diagnose.sh --bundle`'s. Its rules of text are those the App's
 * scrubSecretsFromText applied before they moved here, each with a POSIX
 * form that diagnose.sh's awk runs on the line in lower case, tabs read as
 * spaces, which finds a secret wherever the JavaScript pattern finds one (it
 * may find more: POSIX has no lookaround, so a word boundary is the
 * character before the keyword, kept). What each scrub makes of the corpus
 * both command-line bundles share is held in the App's tests and in
 * Tests/Ops (SupportBundle, DiagnoseSupportBundle).
 */

interface CorpusLine {
  text: string;
  secrets: Array<string>;
  scrubbed: string;
  app: string;
  message: string;
}

interface Corpus {
  about: Array<string>;
  hidden: Array<string>;
  lines: Array<CorpusLine>;
}

const CORPUS: Corpus = JSON.parse(
  fs.readFileSync(path.join(__dirname, "SecretPatternsCorpus.json"), "utf8"),
) as Corpus;

describe("SecretPatterns.json", () => {
  test("holds the App's rules of text, in the order it applies them, each with its POSIX form", () => {
    expect(
      SECRET_PATTERNS.secretsInText.map((rule: SecretTextRule): string => {
        return rule.name;
      }),
    ).toEqual([
      "userPassword",
      "userPasswordInList",
      "s3SecretKey",
      "s3SessionToken",
      "azureAccountKey",
      "tableFunctionPassword",
      "databaseEnginePassword",
      "remotePassword",
      "credentialSetting",
      "credentialNameSetting",
      "credentialNameValue",
      "awsAccessKey",
      "azureConnectionStringKey",
      "connectionString",
      "authHeader",
      "bearerToken",
      "jwt",
    ]);

    for (const rule of SECRET_PATTERNS.secretsInText) {
      expect({ rule: rule.name, global: rule.flags.includes("g") }).toEqual({
        rule: rule.name,
        global: true,
      });
      expect(Object.keys(rule.posix).sort()).toEqual([
        "keep",
        "mask",
        "match",
        "separator",
      ]);

      // Each POSIX part reads as a pattern here too, and the kept start and the separator begin what it finds.
      for (const part of [
        rule.posix.match,
        rule.posix.keep,
        rule.posix.separator,
      ]) {
        expect(() => {
          return new RegExp(part);
        }).not.toThrow();
      }

      expect(
        rule.posix.match.startsWith(
          `${rule.posix.keep}${rule.posix.separator}`,
        ),
      ).toBe(true);
    }
  });

  test("each rule's POSIX form finds a secret in every line of the corpus its JavaScript pattern finds one in", () => {
    for (const rule of SECRET_PATTERNS.secretsInText) {
      const javascript: RegExp = new RegExp(
        rule.pattern,
        rule.flags.replace("g", ""),
      );
      const posix: RegExp = new RegExp(rule.posix.match);
      const found: Array<string> = CORPUS.lines
        .filter((line: CorpusLine): boolean => {
          return javascript.test(line.text);
        })
        .map((line: CorpusLine): string => {
          return line.text;
        });

      expect(found.length).toBeGreaterThan(0);

      for (const text of found) {
        expect({
          rule: rule.name,
          line: text,
          found: posix.test(text.toLowerCase().replace(/[\t\r]/g, " ")),
        }).toEqual({ rule: rule.name, line: text, found: true });
      }
    }
  });

  test("getSecretTextPattern gives each holder a pattern of its own, and names a rule it does not have", () => {
    const first: RegExp = getSecretTextPattern("connectionString");
    const second: RegExp = getSecretTextPattern("connectionString");

    expect(first).not.toBe(second);
    expect(first.source).toBe(second.source);
    expect(first.flags).toBe("gi");
    expect(() => {
      return getSecretTextPattern("noSuchRule");
    }).toThrow("SecretPatterns.json has no rule named noSuchRule");
  });

  test("the statement rules come first, each finds what it keeps, the spaces after that and a quoted value, and each holder gets patterns of its own (#13408)", () => {
    expect(
      SECRET_PATTERNS.secretsInText
        .slice(0, STATEMENT_SECRET_RULE_NAMES.length)
        .map((rule: SecretTextRule): string => {
          return rule.name;
        }),
    ).toEqual(STATEMENT_SECRET_RULE_NAMES);

    const first: Array<RegExp> = getStatementSecretPatterns();
    const second: Array<RegExp> = getStatementSecretPatterns();

    expect(first.length).toBe(STATEMENT_SECRET_RULE_NAMES.length);

    STATEMENT_SECRET_RULE_NAMES.forEach((name: string, index: number): void => {
      expect(first[index]).not.toBe(second[index]);
      expect(first[index]!.source).toBe(getSecretTextPattern(name).source);

      /*
       * The App and an MCP event put a hidden value, in quotes, after the
       * first two groups: they must be all the match holds before it.
       */
      const pattern: RegExp = new RegExp(first[index]!.source, "i");
      const lines: Array<CorpusLine> = CORPUS.lines.filter(
        (line: CorpusLine): boolean => {
          return pattern.test(line.text);
        },
      );

      expect(lines.length).toBeGreaterThan(0);

      for (const line of lines) {
        const match: RegExpExecArray = pattern.exec(line.text)!;

        expect({
          rule: name,
          groups: match.length - 1,
          parts: `${match[1]}${match[2]}${match[3]}`,
          quoted: match[3]!.startsWith("'"),
        }).toEqual({ rule: name, groups: 3, parts: match[0], quoted: true });
      }
    });
  });

  test("a setting whose name says it holds a secret is one; each exception is a name it would take for one", () => {
    for (const name of [
      "ONEUPTIME_SECRET",
      "ENCRYPTION_SECRET",
      "DATABASE_PASSWORD",
      "CLICKHOUSE_PASSWORD",
      "REGISTER_PROBE_KEY",
      "GLOBAL_PROBE_1_KEY",
      "SLACK_APP_CLIENT_SECRET",
      "OPENAI_API_KEY",
      "LETS_ENCRYPT_ACCOUNT_KEY",
      "DATABASE_SSL_CA",
      "WORKFLOW_WEBHOOK_URL",
      "DATABASE_CONNECTION_STRING",
    ]) {
      expect({ name, secret: SECRET_SETTING_NAME_PATTERN.test(name) }).toEqual({
        name,
        secret: true,
      });
    }

    for (const name of [
      "HOST",
      "HTTP_PROTOCOL",
      "APP_TAG",
      "BILLING_ENABLED",
    ]) {
      expect({ name, secret: SECRET_SETTING_NAME_PATTERN.test(name) }).toEqual({
        name,
        secret: false,
      });
    }

    expect(SECRET_SETTING_NAME_EXCEPTIONS.length).toBeGreaterThan(0);

    for (const name of SECRET_SETTING_NAME_EXCEPTIONS) {
      expect({ name, matched: SECRET_SETTING_NAME_PATTERN.test(name) }).toEqual(
        { name, matched: true },
      );
    }
  });

  test("the corpus: what the command-line bundles make of each line holds none of its secrets", () => {
    expect(CORPUS.lines.length).toBeGreaterThan(20);

    for (const line of CORPUS.lines) {
      for (const secret of line.secrets) {
        expect({
          line: line.text,
          secret,
          left: line.scrubbed.includes(secret),
        }).toEqual({
          line: line.text,
          secret,
          left: false,
        });
      }
    }
  });
});
