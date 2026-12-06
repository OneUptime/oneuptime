import SecretPatternsJson from "./SecretPatterns.json";

/*
 * WHAT EVERY SUPPORT BUNDLE HIDES, IN ONE FILE THEY ALL READ (#12797).
 *
 * OneUptime writes a support bundle in three places: the App
 * (/api/admin/health/support-bundle), `npm run doctor -- --bundle` on a
 * Docker Compose host (Scripts/Install/SupportBundle.js) and
 * `./diagnose.sh --bundle` on Kubernetes. Each hides the same secrets, as
 * SecretPatterns.json says them:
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
 *     it, and `mask` in place of the rest.
 *
 * diagnose.sh is downloaded on its own, so it keeps a copy of the POSIX
 * rules, which Tests/Ops/DiagnoseSupportBundle.test.js holds to this file.
 * The App, the doctor and diagnose.sh give the same text for each line of
 * Common/Tests/Server/Utils/SecretPatternsCorpus.json.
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
