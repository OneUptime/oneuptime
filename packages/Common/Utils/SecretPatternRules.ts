import SecretPatternsJson from "./SecretPatterns.json";

/*
 * WHAT EVERY SUPPORT BUNDLE HIDES, IN ONE FILE THEY ALL READ (#12797).
 *
 * This module is named apart from SecretPatterns.json: Node gives an import
 * of a name the JSON beside it under ts-node (npm run dev, the scripts),
 * before a module of the same name, and the JSON has none of the functions
 * below (ModuleNamedLikeJsonGuard).
 *
 * OneUptime writes a support bundle in three places: the server
 * (/api/admin/health/support-bundle, with `oneuptime doctor --bundle`:
 * rust/crates/ou-log-redaction/src/support_bundle.rs), `npm run doctor --
 * --bundle` on a Docker Compose host (Scripts/Install/SupportBundle.js)
 * and `./diagnose.sh --bundle` on Kubernetes. Each hides the same secrets,
 * as SecretPatterns.json says them:
 *
 *   - secretSettingNames: a setting whose name matches holds a secret, so
 *     its value is never shown - but for the names listed as exceptions,
 *     whose values are provably not secrets (a number, a switch).
 *   - secretsInText: credentials written in text - a log line, a stack, a
 *     table's DDL - each as a JavaScript pattern, which the App and the
 *     doctor run with the same replacements, and as the same rule in POSIX
 *     extended regular expressions for awk: `match` on the line in lower
 *     case, `keep` the start of the match left as it was, then the
 *     `separator` after it, when it has one, written " = " when it holds
 *     an equals sign and " " when not, as the JavaScript replacements write
 *     it, and `mask` in place of the rest. POSIX has no look-around: a
 *     word boundary is the character before the word, which `keep` keeps
 *     ((^|[^a-z0-9_])), and what must follow a match is matched and given
 *     back - a value's closing quote ends what is masked, so a ")" after it
 *     stays - or hidden with it: the rest of a word an AWS access key id
 *     begins. The copies of awsAccessKey and jwt take a URL-encoded
 *     character (%3D) for a boundary too: they found a key or a token
 *     after one before they had a boundary, and still do (#13408).
 *
 * diagnose.sh is downloaded on its own, so it keeps a copy of the POSIX
 * rules, which Tests/Ops/DiagnoseSupportBundle.test.js holds to this file.
 * The doctor and diagnose.sh give the same text for each line of
 * Tests/Ops/Fixtures/SecretPatternsCorpus.json, and the server leaves none
 * of its secrets.
 */

export interface SecretTextRule {
  name: string;
  pattern: string;
  flags: string;
  posix: {
    match: string;
    keep: string;
    separator: string;
    mask: string;
  };
}

export interface SecretPatternsFile {
  secretSettingNames: {
    pattern: string;
    flags: string;
    exceptions: Array<string>;
  };
  secretsInText: Array<SecretTextRule>;
}

export const SECRET_PATTERNS: SecretPatternsFile =
  SecretPatternsJson as SecretPatternsFile;

// A setting whose name this matches holds a secret: its value is never shown.
export const SECRET_SETTING_NAME_PATTERN: RegExp = new RegExp(
  SECRET_PATTERNS.secretSettingNames.pattern,
  SECRET_PATTERNS.secretSettingNames.flags,
);

// The names it matches whose values are provably not secrets.
export const SECRET_SETTING_NAME_EXCEPTIONS: ReadonlyArray<string> =
  SECRET_PATTERNS.secretSettingNames.exceptions;

/*
 * The JavaScript pattern of a rule of secretsInText, by its name, as a new
 * RegExp: a global one keeps where it last matched, so each holder gets its
 * own.
 */
export function getSecretTextPattern(name: string): RegExp {
  const rule: SecretTextRule | undefined = SECRET_PATTERNS.secretsInText.find(
    (entry: SecretTextRule): boolean => {
      return entry.name === name;
    },
  );

  if (!rule) {
    throw new Error(`SecretPatterns.json has no rule named ${name}`);
  }

  return new RegExp(rule.pattern, rule.flags);
}

/*
 * The rules of secretsInText that find a secret where a SQL statement
 * writes it, which come first, in this order: a ClickHouse user's password
 * (#13399); the secret access key and the session token an S3 table
 * function or engine is called with, an Azure storage account's key, and
 * the password of mysql(), postgresql(), mongodb(), redis(), remote() and
 * remoteSecure() and of their table and database engines (#13408). Each
 * reads the shape of a statement and never a word of a sentence, so the
 * App hides them in a message a person reads too, and an MCP event
 * (Types/Mcp/McpClosedLoopEvent) in its text. Each replaces its value
 * after what it keeps (group 1) and the spaces after that (group 2).
 */
export const STATEMENT_SECRET_RULE_NAMES: ReadonlyArray<string> = [
  "userPassword",
  "userPasswordInList",
  "s3SecretKey",
  "s3SessionToken",
  "azureAccountKey",
  "tableFunctionPassword",
  "databaseEnginePassword",
  "remotePassword",
];

// The JavaScript pattern of each statement rule, in order, each a new RegExp.
export function getStatementSecretPatterns(): Array<RegExp> {
  return STATEMENT_SECRET_RULE_NAMES.map((name: string): RegExp => {
    return getSecretTextPattern(name);
  });
}
