import fs from "fs";
import path from "path";

/*
 * THE SETTINGS ONEUPTIME'S CODE READS, FROM THE CODE ITSELF (#14400).
 *
 * The list of settings (Settings.ts) says what each setting is; this says
 * which of them anything still reads. The Node.js server read 973 names,
 * and when the Rust server took its place the list kept them all: about
 * 250 that nothing read any more were still in config.example.env, the
 * chart and the docs, and npm run doctor said they were fine. So
 * `npm run generate-settings` reads the code that runs, and:
 *
 *   - writes every setting the Rust services read
 *     (rust/crates/ou-config/src/settings_read.txt);
 *   - writes every setting OneUptime knew that nothing reads now, and why
 *     (rust/crates/ou-config/src/settings_not_read.txt, the chart's
 *     files/settings-not-read.txt and SettingRegistry.json's notRead), which
 *     the server names at start when one is set, and npm run doctor,
 *     oneuptime doctor and the chart's check name too;
 *   - leaves those out of the chart's files/setting-names.txt, so an
 *     extraEnv entry that sets one is named.
 *
 * What is read, and by what:
 *
 *   - the Rust services: every crate the server, the Runner and the
 *     ingress are built from (their binaries and the crates they depend
 *     on, but the operator tooling: ou-ops, ou-codegen, ou-cli), each file
 *     the crate compiles (its modules, followed from lib.rs or main.rs),
 *     without what only tests compile (#[cfg(test)], #[test], the testkit
 *     and testing features). A name is read there when a string literal in
 *     the code is the name, or when a template in the same file builds it
 *     from a literal there: "{prefix}_PER_IP_PER_WINDOW" with
 *     "IDENTITY_LOGIN_RATE_LIMIT" (ou-security's rate limits),
 *     "REDIS_{suffix}" with "SENTINELS" (ou-cache). A literal names a
 *     setting far more often than it is anything else, so a name the code
 *     only mentions counts as read: the list errs towards saying nothing.
 *     The server of the Enterprise Edition is one of them, and its own code
 *     (ee/Rust) is not in every checkout: core is built and tested without
 *     ee/. So the settings that code reads are written down too
 *     (ReadByEnterprise.txt, here), and a checkout without it reads them
 *     there.
 *   - nginx in the ingress image: the names its templates and scripts in
 *     packages/Nginx hold, outside their comments.
 *   - Docker Compose: a name a compose file uses itself (an image's tag,
 *     a published port), or hands a container under a name the program
 *     there reads: GLOBAL_PROBE_1_NAME is read, as the probe reads the
 *     PROBE_NAME Compose gives it from it; GLOBAL_PROBE_1_..._DISK_BYTES
 *     too, as the browser runner (packages/BrowserRunner) reads the name
 *     it is given. Another image's program (PostgreSQL, ClamAV) reads
 *     what it is given.
 *
 * Pure but for reading the repository's files: no dependencies, so the
 * generator and the tests run it alike.
 */

// The binaries of OneUptime's services, from the repository's root: what the server's images run.
export const SERVICE_BINARIES: ReadonlyArray<string> = [
  "rust/bins/oneuptime",
  "rust/bins/oneuptime-runner",
  "rust/bins/oneuptime-ingress",
  "rust/bins/oneuptime-sip-voice-gateway",
  "ee/Rust/oneuptime-enterprise",
];

// The Enterprise Edition's own code, from the repository's root.
export const ENTERPRISE_CODE: string = "ee/Rust";

/*
 * Each setting that code reads, a name a line, as npm run generate-settings
 * writes it where ee/ is there. Without ee/ (Common Test removes it), the
 * settings only the Enterprise Edition reads would look like ones nothing
 * reads, and the files made there would say so.
 */
export const ENTERPRISE_READS_FILE: string =
  "Scripts/Settings/Config/ReadByEnterprise.txt";

/*
 * Crates the services' binaries depend on that read no setting of the
 * services': the operator's tooling (oneuptime doctor, update, generate),
 * which checks config.env's settings without using them.
 */
export const TOOLING_CRATES: ReadonlyArray<string> = [
  "ou-ops",
  "ou-codegen",
  "ou-cli",
];

// The ingress image's files nginx and its scripts read settings in.
export const NGINX_FILES: ReadonlyArray<string> = [
  "packages/Nginx/default.conf.template",
  "packages/Nginx/envsubst-on-templates.sh",
  "packages/Nginx/nginx.conf",
  "packages/Nginx/run.sh",
];

// A setting's name: DATABASE_HOST, HOST.
const SETTING_NAME: RegExp = /^[A-Z][A-Z0-9_]*[A-Z0-9]$/;

// A literal a name may be built from: SENTINELS, IDENTITY_LOGIN_RATE_LIMIT.
const NAME_PART: RegExp = /^_?[A-Z0-9][A-Z0-9_]*$/;

// A template with one placeholder that builds a name: "{prefix}_PER_IP", "REDIS_{suffix}".
const NAME_TEMPLATE: RegExp =
  /^([A-Z0-9_]*)\{[A-Za-z0-9_]*(?::[^{}]*)?\}([A-Z0-9_]*)$/;

// A Cargo.toml that is a workspace's.
const WORKSPACE_SECTION: RegExp = /^\[workspace\]$/m;

// What a string literal may begin with: r"..", br"..", b"..", c"..", cr"..".
const STRING_PREFIX: RegExp = /^(?:br|cr|b|c|r)(?=["#])/;

const WHITE_SPACE: RegExp = /\s/;

// #[cfg(...)], its predicate.
const CFG_ATTRIBUTE: RegExp = /^cfg\((.*)\)$/;

// all(test, ...): only ever compiled with test.
const ALL_OF_TEST: RegExp = /^all\(test(,|\))/;

// any(test, ...) whose every part is test (a test feature reads as test).
const ANY_OF_TESTS: RegExp = /^any\(test(,test)*\)$/;

const HAS_UPPERCASE: RegExp = /[A-Z]/;

// A line of a file of nginx's, a script's or a compose file's that is a comment.
const COMMENT_LINE: RegExp = /^\s*#/;

/*
 * The source files of a program of this repository, and its package.json,
 * whose scripts its container runs (packages/E2E's curls
 * E2E_TESTS_FAILED_WEBHOOK_URL).
 */
const PROGRAM_SOURCE_FILE: RegExp =
  /^package\.json$|\.(?:ts|tsx|js|mjs|cjs|sh)$/;

/*
 * ---------------------------------------------------------------------------
 * Cargo: the crates the services are built from.
 * ---------------------------------------------------------------------------
 */

interface CargoDependency {
  name: string;
  // Declared as name.workspace = true: the workspace's table says where it is.
  isFromWorkspace: boolean;
  // A path dependency's folder, as written.
  path: string | null;
  // Linked only when a feature asks for it (optional = true).
  isOptional?: boolean | undefined;
}

// The features only tests turn on, as #[cfg(feature = ...)] names them too.
export const TEST_FEATURES: ReadonlyArray<string> = [
  "testing",
  "testkit",
  "test-support",
];

// The sections of a Cargo.toml whose dependencies the built code links: not dev- or build-dependencies.
const LINKED_SECTION: RegExp =
  /^\[(?:target\.[^\]]*\.)?(?:dependencies|workspace\.dependencies)\]$/;

// One dependency of a section: name = ..., or name.workspace = true.
const DEPENDENCY_LINE: RegExp = /^([A-Za-z0-9_-]+)(\.workspace)?\s*=\s*(.*)$/;

const DEPENDENCY_PATH: RegExp = /\bpath\s*=\s*"([^"]+)"/;

const DEPENDENCY_FROM_WORKSPACE: RegExp = /\bworkspace\s*=\s*true\b/;

const DEPENDENCY_OPTIONAL: RegExp = /\boptional\s*=\s*true\b/;

// A feature of [features]: name = ["dep:x", "x/feature", "x"].
const FEATURE_LINE: RegExp = /^([A-Za-z0-9_-]+)\s*=\s*\[(.*)\]$/;

// The dependencies a Cargo.toml's linked sections declare.
export const cargoDependenciesOf: (toml: string) => Array<CargoDependency> = (
  toml: string,
): Array<CargoDependency> => {
  const dependencies: Array<CargoDependency> = [];
  let isLinked: boolean = false;

  for (const raw of toml.split("\n")) {
    const line: string = raw.replace(/#.*$/, "").trim();

    if (line.startsWith("[")) {
      isLinked = LINKED_SECTION.test(line);
      continue;
    }

    const match: RegExpExecArray | null = isLinked
      ? DEPENDENCY_LINE.exec(line)
      : null;

    if (!match) {
      continue;
    }

    const value: string = match[3] || "";
    const pathMatch: RegExpExecArray | null = DEPENDENCY_PATH.exec(value);

    const dependency: CargoDependency = {
      name: match[1] as string,
      isFromWorkspace:
        Boolean(match[2]) || DEPENDENCY_FROM_WORKSPACE.test(value),
      path: pathMatch ? (pathMatch[1] as string) : null,
    };

    if (DEPENDENCY_OPTIONAL.test(value)) {
      dependency.isOptional = true;
    }

    dependencies.push(dependency);
  }

  return dependencies;
};

/*
 * The optional dependencies of a Cargo.toml that only test features turn
 * on: ou-frontend-host's ou-testkit, for its `testing` feature. The
 * services' builds never link them.
 */
export const testOnlyOptionalDependenciesOf: (toml: string) => Set<string> = (
  toml: string,
): Set<string> => {
  const enabledBy: Map<string, Array<string>> = new Map();
  let isFeatures: boolean = false;

  for (const raw of toml.split("\n")) {
    const line: string = raw.replace(/#.*$/, "").trim();

    if (line.startsWith("[")) {
      isFeatures = line === "[features]";
      continue;
    }

    const feature: RegExpExecArray | null = isFeatures
      ? FEATURE_LINE.exec(line)
      : null;

    if (!feature) {
      continue;
    }

    for (const entry of (feature[2] as string).matchAll(/"([^"]+)"/g)) {
      const dependency: string = (entry[1] as string)
        .replace(/^dep:/, "")
        .replace(/\?\/.*$/, "")
        .replace(/\/.*$/, "");
      const features: Array<string> = enabledBy.get(dependency) || [];
      features.push(feature[1] as string);
      enabledBy.set(dependency, features);
    }
  }

  const testOnly: Set<string> = new Set();

  for (const dependency of cargoDependenciesOf(toml)) {
    const features: Array<string> = enabledBy.get(dependency.name) || [];

    if (
      dependency.isOptional &&
      features.length > 0 &&
      features.every((name: string): boolean => {
        return TEST_FEATURES.includes(name);
      })
    ) {
      testOnly.add(dependency.name);
    }
  }

  return testOnly;
};

const readIfThere: (file: string) => string | null = (
  file: string,
): string | null => {
  try {
    return fs.readFileSync(file, "utf8");
  } catch {
    return null;
  }
};

// The folder of the workspace a crate is in: the nearest folder up whose Cargo.toml has [workspace].
const workspaceOf: (crateDir: string, root: string) => string | null = (
  crateDir: string,
  root: string,
): string | null => {
  let dir: string = path.dirname(crateDir);

  while (dir.startsWith(root)) {
    const toml: string | null = readIfThere(path.join(dir, "Cargo.toml"));

    if (toml !== null && WORKSPACE_SECTION.test(toml)) {
      return dir;
    }

    const up: string = path.dirname(dir);

    if (up === dir) {
      break;
    }

    dir = up;
  }

  return null;
};

export interface ServiceCrate {
  // The package's folder name: ou-app.
  name: string;
  // Its folder, absolute.
  dir: string;
}

/*
 * Every crate a service's binary is built from: the binaries, and the
 * crates they depend on by path (in rust/ and ee/Rust/), each once, but
 * the tooling. A binary or workspace that is not there (ee/ in a
 * checkout without it) is left out.
 */
export const serviceCratesOf: (root: string) => Array<ServiceCrate> = (
  root: string,
): Array<ServiceCrate> => {
  const found: Map<string, ServiceCrate> = new Map();
  const queue: Array<string> = SERVICE_BINARIES.map((binary: string) => {
    return path.join(root, binary);
  });
  const workspaceTables: Map<string, Map<string, string>> = new Map();

  const workspaceTableOf: (workspace: string) => Map<string, string> = (
    workspace: string,
  ): Map<string, string> => {
    const cached: Map<string, string> | undefined =
      workspaceTables.get(workspace);

    if (cached) {
      return cached;
    }

    const table: Map<string, string> = new Map();
    const toml: string = readIfThere(path.join(workspace, "Cargo.toml")) || "";

    for (const dependency of cargoDependenciesOf(toml)) {
      if (dependency.path) {
        table.set(dependency.name, path.resolve(workspace, dependency.path));
      }
    }

    workspaceTables.set(workspace, table);

    return table;
  };

  while (queue.length > 0) {
    const dir: string = queue.shift() as string;
    const name: string = path.basename(dir);

    if (found.has(dir) || TOOLING_CRATES.includes(name)) {
      continue;
    }

    const toml: string | null = readIfThere(path.join(dir, "Cargo.toml"));

    if (toml === null) {
      continue;
    }

    found.set(dir, { name: name, dir: dir });

    const workspace: string | null = workspaceOf(dir, root);
    const testOnly: Set<string> = testOnlyOptionalDependenciesOf(toml);

    for (const dependency of cargoDependenciesOf(toml)) {
      let target: string | null = null;

      if (testOnly.has(dependency.name)) {
        continue;
      }

      if (dependency.path) {
        target = path.resolve(dir, dependency.path);
      } else if (dependency.isFromWorkspace && workspace) {
        target = workspaceTableOf(workspace).get(dependency.name) || null;
      }

      if (target && !found.has(target)) {
        queue.push(target);
      }
    }
  }

  return Array.from(found.values()).sort(
    (a: ServiceCrate, b: ServiceCrate): number => {
      return a.dir < b.dir ? -1 : a.dir > b.dir ? 1 : 0;
    },
  );
};

/*
 * ---------------------------------------------------------------------------
 * Rust: the tokens of a file, as far as finding its strings and items needs.
 * ---------------------------------------------------------------------------
 */

export enum RustTokenKind {
  String = "string",
  Ident = "ident",
  Punct = "punct",
}

export interface RustToken {
  kind: RustTokenKind;
  // A string's value as written between its quotes; an identifier; a punctuation character.
  text: string;
}

const IDENT_START: RegExp = /[A-Za-z_]/;
const IDENT_PART: RegExp = /[A-Za-z0-9_]/;
const DIGIT: RegExp = /[0-9]/;

/*
 * The tokens of Rust source: strings (raw, byte and C strings too),
 * identifiers and punctuation, without comments (doc comments too),
 * character literals, lifetimes and numbers. An escape in a string stays
 * as written: "\n" is a backslash and an n, which no setting's name holds.
 */
export const lexRust: (source: string) => Array<RustToken> = (
  source: string,
): Array<RustToken> => {
  const tokens: Array<RustToken> = [];
  const length: number = source.length;
  let at: number = 0;

  // A quoted string from `open`, the quote: its text, and where it ends.
  const quoted: (open: number) => number = (open: number): number => {
    let end: number = open + 1;

    while (end < length && source[end] !== '"') {
      end += source[end] === "\\" ? 2 : 1;
    }

    tokens.push({
      kind: RustTokenKind.String,
      text: source.slice(open + 1, end),
    });

    return end + 1;
  };

  // A raw string from `start`, at its first #: r#"..."#, as many # as it opens with.
  const raw: (start: number) => number = (start: number): number => {
    let hashes: number = 0;

    while (source[start + hashes] === "#") {
      hashes++;
    }

    const closing: string = `"${"#".repeat(hashes)}`;
    const open: number = start + hashes;
    const end: number = source.indexOf(closing, open + 1);
    const stop: number = end === -1 ? length : end;

    tokens.push({
      kind: RustTokenKind.String,
      text: source.slice(open + 1, stop),
    });

    return stop + closing.length;
  };

  while (at < length) {
    const char: string = source[at] as string;
    const next: string = source[at + 1] || "";

    if (char === "/" && next === "/") {
      const end: number = source.indexOf("\n", at);
      at = end === -1 ? length : end;
      continue;
    }

    if (char === "/" && next === "*") {
      let depth: number = 1;
      at += 2;

      while (at < length && depth > 0) {
        if (source[at] === "/" && source[at + 1] === "*") {
          depth++;
          at += 2;
        } else if (source[at] === "*" && source[at + 1] === "/") {
          depth--;
          at += 2;
        } else {
          at++;
        }
      }

      continue;
    }

    if (char === '"') {
      at = quoted(at);
      continue;
    }

    // r"..." and r#"..."#; br"...", b"...", c"...", cr"...".
    if (char === "r" || char === "b" || char === "c") {
      const prefix: RegExpExecArray | null = STRING_PREFIX.exec(
        source.slice(at, at + 3),
      );

      if (prefix) {
        const after: number = at + (prefix[0] as string).length;
        const isRaw: boolean = (prefix[0] as string).endsWith("r");

        if (source[after] === '"' && !isRaw) {
          at = quoted(after);
          continue;
        }

        if (isRaw && (source[after] === '"' || source[after] === "#")) {
          // r#ident is a raw identifier, not a raw string.
          let hashes: number = after;

          while (source[hashes] === "#") {
            hashes++;
          }

          if (source[hashes] === '"') {
            at = raw(after);
            continue;
          }
        }
      }
    }

    if (char === "'") {
      // A character literal ('a', '\n', '\'', '\u{1F600}'), else a lifetime ('a, 'static).
      if (next === "\\") {
        const end: number = source.indexOf("'", at + 3);
        at = end === -1 ? length : end + 1;
        continue;
      }

      const codePoint: number | undefined = source.codePointAt(at + 1);
      const width: number =
        codePoint !== undefined && codePoint > 0xffff ? 2 : 1;

      if (source[at + 1 + width] === "'") {
        at += 2 + width;
        continue;
      }

      at++;

      while (at < length && IDENT_PART.test(source[at] as string)) {
        at++;
      }

      continue;
    }

    if (IDENT_START.test(char)) {
      let end: number = at + 1;

      while (end < length && IDENT_PART.test(source[end] as string)) {
        end++;
      }

      tokens.push({ kind: RustTokenKind.Ident, text: source.slice(at, end) });
      at = end;
      continue;
    }

    if (DIGIT.test(char)) {
      // 10, 0x1F, 1_000u64, 1.5e3: never the start of a range (1..2).
      at++;

      while (at < length) {
        const part: string = source[at] as string;

        if (
          IDENT_PART.test(part) ||
          (part === "." && DIGIT.test(source[at + 1] || ""))
        ) {
          at++;
        } else {
          break;
        }
      }

      continue;
    }

    if (!WHITE_SPACE.test(char)) {
      tokens.push({ kind: RustTokenKind.Punct, text: char });
    }

    at++;
  }

  return tokens;
};

/*
 * ---------------------------------------------------------------------------
 * Rust: what a file compiles outside tests, and the modules it declares.
 * ---------------------------------------------------------------------------
 */

const OPENS: string = "([{";
const CLOSES: string = ")]}";

/*
 * Whether an attribute's tokens (between #[ and ]) compile what follows
 * for tests only: #[test], #[cfg(test)], #[cfg(all(test, ...))], and the
 * features only tests turn on (testkit, testing), alone or with test in
 * an any(...). #[cfg(not(test))] is the production build's.
 */
export const isTestOnlyAttribute: (
  tokens: ReadonlyArray<RustToken>,
) => boolean = (tokens: ReadonlyArray<RustToken>): boolean => {
  const text: string = tokens
    .map((token: RustToken): string => {
      return token.kind === RustTokenKind.String
        ? `"${token.text}"`
        : token.text;
    })
    .join("");

  if (text === "test" || text === "tokio::test" || text === "sqlx::test") {
    return true;
  }

  const cfg: RegExpExecArray | null = CFG_ATTRIBUTE.exec(text);

  if (!cfg) {
    return false;
  }

  const predicate: string = (cfg[1] as string).replace(
    /feature="([^"]+)"/g,
    (whole: string, feature: string): string => {
      return TEST_FEATURES.includes(feature) ? "test" : whole;
    },
  );

  return (
    predicate === "test" ||
    ALL_OF_TEST.test(predicate) ||
    ANY_OF_TESTS.test(predicate)
  );
};

export interface RustModuleDeclaration {
  // The module's name: mod name;
  name: string;
  // Its #[path = "..."], when it has one.
  pathAttribute: string | null;
  // The inline modules (mod a { ... }) it is declared in, outermost first.
  inline: Array<string>;
}

export interface RustFileCode {
  // Every string literal the file compiles outside tests, in order.
  strings: Array<string>;
  // The modules it declares in files of their own (mod name;), outside tests.
  modules: Array<RustModuleDeclaration>;
}

/*
 * The strings a file's code holds outside tests and attributes (a doc
 * comment, #[serde(rename = "...")]), and the modules it declares that
 * are not for tests. An item, field, arm or statement whose attributes
 * make it test-only is left out up to where it ends: its ; or , or the }
 * of its body, or the end of the block it is in.
 */
export const rustFileCode: (source: string) => RustFileCode = (
  source: string,
): RustFileCode => {
  const tokens: Array<RustToken> = lexRust(source);
  const strings: Array<string> = [];
  const modules: Array<RustModuleDeclaration> = [];
  // The inline modules open at this point, with the depth their body's { is at.
  const inline: Array<{ name: string; depth: number }> = [];
  let depth: number = 0;
  let at: number = 0;
  // The attributes of the item about to start: its #[path] and whether it is for tests.
  let pendingPath: string | null = null;
  let isPendingTestOnly: boolean = false;

  // The index after the attribute that opens at `start` (its #), and its inner tokens.
  const attributeAt: (start: number) => {
    end: number;
    inner: Array<RustToken>;
  } = (start: number): { end: number; inner: Array<RustToken> } => {
    const open: number =
      tokens[start + 1]?.text === "!" ? start + 2 : start + 1;
    let level: number = 0;
    let end: number = open;

    for (; end < tokens.length; end++) {
      const token: RustToken = tokens[end] as RustToken;

      if (token.kind !== RustTokenKind.Punct) {
        continue;
      }

      if (OPENS.includes(token.text)) {
        level++;
      } else if (CLOSES.includes(token.text)) {
        level--;

        if (level === 0) {
          break;
        }
      }
    }

    return { end: end + 1, inner: tokens.slice(open + 1, end) };
  };

  // Where the item that starts at `start` ends: after its ; or , or its body's }, or at the } of the block it is in.
  const itemEnd: (start: number) => number = (start: number): number => {
    let level: number = 0;

    for (let index: number = start; index < tokens.length; index++) {
      const token: RustToken = tokens[index] as RustToken;

      if (token.kind !== RustTokenKind.Punct) {
        continue;
      }

      if (OPENS.includes(token.text)) {
        level++;
      } else if (CLOSES.includes(token.text)) {
        if (level === 0) {
          return index;
        }

        level--;

        if (level === 0 && token.text === "}") {
          return index + 1;
        }
      } else if (level === 0 && (token.text === ";" || token.text === ",")) {
        return index + 1;
      }
    }

    return tokens.length;
  };

  while (at < tokens.length) {
    const token: RustToken = tokens[at] as RustToken;

    if (
      token.kind === RustTokenKind.Punct &&
      token.text === "#" &&
      (tokens[at + 1]?.text === "[" ||
        (tokens[at + 1]?.text === "!" && tokens[at + 2]?.text === "["))
    ) {
      const isInner: boolean = tokens[at + 1]?.text === "!";
      const attribute: { end: number; inner: Array<RustToken> } =
        attributeAt(at);

      if (!isInner) {
        if (isTestOnlyAttribute(attribute.inner)) {
          isPendingTestOnly = true;
        }

        if (
          attribute.inner.length === 3 &&
          attribute.inner[0]?.text === "path" &&
          attribute.inner[1]?.text === "=" &&
          attribute.inner[2]?.kind === RustTokenKind.String
        ) {
          pendingPath = attribute.inner[2].text;
        }
      } else if (isTestOnlyAttribute(attribute.inner) && depth === 0) {
        // #![cfg(test)] at the top: the whole file is for tests.
        return { strings: [], modules: [] };
      }

      at = attribute.end;
      continue;
    }

    if (isPendingTestOnly) {
      // A test-only module declared in a file of its own is not followed.
      at = itemEnd(at);
      isPendingTestOnly = false;
      pendingPath = null;
      continue;
    }

    if (token.kind === RustTokenKind.Ident && token.text === "mod") {
      const name: RustToken | undefined = tokens[at + 1];
      const after: RustToken | undefined = tokens[at + 2];

      if (name?.kind === RustTokenKind.Ident && after?.text === ";") {
        modules.push({
          name: name.text,
          pathAttribute: pendingPath,
          inline: inline.map((open: { name: string }): string => {
            return open.name;
          }),
        });
        pendingPath = null;
        at += 3;
        continue;
      }

      if (name?.kind === RustTokenKind.Ident && after?.text === "{") {
        inline.push({ name: name.text, depth: depth });
        pendingPath = null;
        depth++;
        at += 3;
        continue;
      }
    }

    if (token.kind === RustTokenKind.String) {
      strings.push(token.text);
    } else if (token.kind === RustTokenKind.Punct) {
      if (OPENS.includes(token.text)) {
        depth++;
      } else if (CLOSES.includes(token.text)) {
        depth--;

        if (
          token.text === "}" &&
          inline.length > 0 &&
          inline[inline.length - 1]?.depth === depth
        ) {
          inline.pop();
        }
      }
    }

    // An attribute's path applies to the next item only.
    if (
      token.kind === RustTokenKind.Punct &&
      (token.text === ";" || token.text === "}")
    ) {
      pendingPath = null;
    }

    at++;
  }

  return { strings: strings, modules: modules };
};

// Whether a file is a crate's root or a mod.rs: its modules' files are beside it, not in a folder of its name.
const isModRsFile: (
  file: string,
  crateRoots: ReadonlySet<string>,
) => boolean = (file: string, crateRoots: ReadonlySet<string>): boolean => {
  return crateRoots.has(file) || path.basename(file) === "mod.rs";
};

// The file a module declaration in `file` is in, or null when there is none.
const moduleFileOf: (
  file: string,
  declaration: RustModuleDeclaration,
  crateRoots: ReadonlySet<string>,
) => string | null = (
  file: string,
  declaration: RustModuleDeclaration,
  crateRoots: ReadonlySet<string>,
): string | null => {
  const dir: string = path.dirname(file);
  const own: string = isModRsFile(file, crateRoots)
    ? dir
    : path.join(dir, path.basename(file, ".rs"));

  if (declaration.pathAttribute !== null) {
    const base: string =
      declaration.inline.length === 0
        ? dir
        : path.join(own, ...declaration.inline);
    const target: string = path.resolve(base, declaration.pathAttribute);

    return fs.existsSync(target) ? target : null;
  }

  const base: string = path.join(own, ...declaration.inline);

  for (const candidate of [
    path.join(base, `${declaration.name}.rs`),
    path.join(base, declaration.name, "mod.rs"),
  ]) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }

  return null;
};

// A crate's roots: src/lib.rs, src/main.rs and each src/bin/ program.
const crateRootsOf: (crateDir: string) => Array<string> = (
  crateDir: string,
): Array<string> => {
  const roots: Array<string> = [];

  for (const name of ["lib.rs", "main.rs"]) {
    const file: string = path.join(crateDir, "src", name);

    if (fs.existsSync(file)) {
      roots.push(file);
    }
  }

  const bin: string = path.join(crateDir, "src", "bin");

  if (fs.existsSync(bin)) {
    for (const entry of fs.readdirSync(bin, { withFileTypes: true })) {
      if (entry.isFile() && entry.name.endsWith(".rs")) {
        roots.push(path.join(bin, entry.name));
      } else if (
        entry.isDirectory() &&
        fs.existsSync(path.join(bin, entry.name, "main.rs"))
      ) {
        roots.push(path.join(bin, entry.name, "main.rs"));
      }
    }
  }

  return roots;
};

export interface RustFileStrings {
  // From the repository's root.
  file: string;
  strings: Array<string>;
}

// Each file the service crates compile outside tests, and its strings.
export const serviceRustFilesOf: (root: string) => Array<RustFileStrings> = (
  root: string,
): Array<RustFileStrings> => {
  const files: Array<RustFileStrings> = [];
  const seen: Set<string> = new Set();

  for (const crate of serviceCratesOf(root)) {
    const roots: Array<string> = crateRootsOf(crate.dir);
    const rootSet: ReadonlySet<string> = new Set(roots);
    const queue: Array<string> = roots.slice();

    while (queue.length > 0) {
      const file: string = queue.shift() as string;

      if (seen.has(file)) {
        continue;
      }

      seen.add(file);

      const code: RustFileCode = rustFileCode(fs.readFileSync(file, "utf8"));

      files.push({
        file: path.relative(root, file).split(path.sep).join("/"),
        strings: code.strings,
      });

      for (const declaration of code.modules) {
        const target: string | null = moduleFileOf(file, declaration, rootSet);

        if (target) {
          queue.push(target);
        }
      }
    }
  }

  return files.sort((a: RustFileStrings, b: RustFileStrings): number => {
    return a.file < b.file ? -1 : a.file > b.file ? 1 : 0;
  });
};

/*
 * The setting names a file's strings name: each that is one, and each a
 * template there builds from a string there, two templates deep
 * ("PUBLIC_MESSAGE_RATE_LIMIT_{name}" of "{name}_PER_IP" of "MAGIC_LINKS").
 */
export const namesInStrings: (strings: ReadonlyArray<string>) => Set<string> = (
  strings: ReadonlyArray<string>,
): Set<string> => {
  const parts: Set<string> = new Set();
  const templates: Array<{ before: string; after: string }> = [];

  for (const text of strings) {
    if (NAME_PART.test(text)) {
      parts.add(text);
      continue;
    }

    const template: RegExpExecArray | null = NAME_TEMPLATE.exec(text);

    if (template && HAS_UPPERCASE.test(`${template[1]}${template[2]}`)) {
      templates.push({
        before: template[1] as string,
        after: template[2] as string,
      });
    }
  }

  let all: Set<string> = new Set(parts);

  for (let round: number = 0; round < 2 && templates.length > 0; round++) {
    const next: Set<string> = new Set(all);

    for (const template of templates) {
      for (const part of all) {
        next.add(`${template.before}${part}${template.after}`);
      }
    }

    all = next;
  }

  const names: Set<string> = new Set();

  for (const name of all) {
    if (SETTING_NAME.test(name)) {
      names.add(name);
    }
  }

  return names;
};

/*
 * ---------------------------------------------------------------------------
 * nginx and Docker Compose.
 * ---------------------------------------------------------------------------
 */

// The names a file of nginx's or a shell script's holds, outside # comments.
export const namesInConfigText: (text: string) => Set<string> = (
  text: string,
): Set<string> => {
  const names: Set<string> = new Set();

  for (const line of text.split("\n")) {
    if (COMMENT_LINE.test(line)) {
      continue;
    }

    for (const match of line.matchAll(/\b[A-Z][A-Z0-9_]*[A-Z0-9]\b/g)) {
      names.add(match[0]);
    }
  }

  return names;
};

/*
 * The compose files an install runs: npm start reads config.env into them,
 * and compose.quickstart.yml is made from them.
 */
export const COMPOSE_FILES: ReadonlyArray<string> = [
  "docker-compose.base.yml",
  "docker-compose.yml",
  "docker-compose.scale.yml",
  "docker-compose.low-ram.yml",
];

// What runs in a compose service's container, for the settings it is given.
export enum ComposeProgram {
  // One of the Rust services, or nginx in the ingress image: read when their code reads it.
  Services = "services",
  // Another image's program, not OneUptime's code: PostgreSQL, ClickHouse, Valkey, ClamAV, PgBouncer.
  ThirdParty = "third-party",
}

/*
 * The program of each service of the compose files: one of the Rust
 * services', a program of this repository (the folder its code is in,
 * searched for the name), or another image's. A service not here stops
 * `npm run generate-settings`, which cannot tell what reads its settings.
 */
export const COMPOSE_SERVICE_PROGRAMS: Readonly<
  Record<string, ComposeProgram | string>
> = {
  app: ComposeProgram.Services,
  worker: ComposeProgram.Services,
  "critical-worker": ComposeProgram.Services,
  "telemetry-writer": ComposeProgram.Services,
  "probe-1": ComposeProgram.Services,
  "probe-2": ComposeProgram.Services,
  "global-runner": ComposeProgram.Services,
  ingress: ComposeProgram.Services,
  home: ComposeProgram.Services,
  "browser-runner": "packages/BrowserRunner/src",
  "sip-voice-gateway": ComposeProgram.Services,
  "test-server": "packages/TestServer",
  e2e: "packages/E2E",
  postgres: ComposeProgram.ThirdParty,
  clickhouse: ComposeProgram.ThirdParty,
  valkey: ComposeProgram.ThirdParty,
  clamav: ComposeProgram.ThirdParty,
  pgbouncer: ComposeProgram.ThirdParty,
  fluentd: ComposeProgram.ThirdParty,
  "fluent-bit": ComposeProgram.ThirdParty,
};

// One setting a compose service's container is given: its name there, and the settings of config.env it is made from.
export interface ComposeEnvironmentEntry {
  target: string;
  sources: Array<string>;
}

// A service of a compose file, or an x- block of settings services merge (<<: *name).
export interface ComposeBlock {
  name: string;
  isService: boolean;
  // The x- blocks it merges, by their anchor's name.
  merges: Array<string>;
  entries: Array<ComposeEnvironmentEntry>;
}

export interface ComposeReads {
  // Names Compose itself uses: an image's tag, a published port, a volume's file.
  own: Set<string>;
  // Every block of every compose file, services by their name and x- blocks by their anchor's.
  blocks: Array<ComposeBlock>;
}

// A top-level key of a compose file: services:, or x-name: &anchor.
const COMPOSE_TOP_LEVEL: RegExp = /^([A-Za-z][\w-]*):(?:\s*&([\w-]+))?/;

// A service under services:.
const COMPOSE_SERVICE: RegExp = /^ {2}([a-z0-9][\w-]*):\s*$/;

// A merge: <<: *name, or <<: [*a, *b].
const COMPOSE_MERGE: RegExp = /^\s+<<:\s*(.*)$/;

const COMPOSE_ALIAS: RegExp = /\*([\w-]+)/g;

// A container's setting: NAME: value, or NAME: alone, handed on as itself.
const COMPOSE_ENVIRONMENT_LINE: RegExp = /^\s+([A-Z][A-Z0-9_]*):(?:\s+(.*))?$/;

// ${NAME}, ${NAME:-...}, $NAME; never $$NAME, the container's shell's own.
const COMPOSE_REFERENCE: RegExp = /(?<!\$)\$\{?([A-Z][A-Z0-9_]*)/g;

const referencesIn: (text: string) => Array<string> = (
  text: string,
): Array<string> => {
  return Array.from(
    text.replace(/\$\$/g, "").matchAll(COMPOSE_REFERENCE),
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
};

/*
 * What a compose file reads of config.env: the names it uses itself, and
 * the settings each service and x- block hands a container, each under its
 * name there.
 */
export const composeReadsOf: (texts: ReadonlyArray<string>) => ComposeReads = (
  texts: ReadonlyArray<string>,
): ComposeReads => {
  const own: Set<string> = new Set();
  const blocks: Array<ComposeBlock> = [];

  for (const text of texts) {
    let block: ComposeBlock | null = null;
    let isInServices: boolean = false;

    for (const line of text.split("\n")) {
      if (COMMENT_LINE.test(line) || line.trim() === "") {
        continue;
      }

      const topLevel: RegExpExecArray | null = COMPOSE_TOP_LEVEL.exec(line);

      if (topLevel) {
        isInServices = topLevel[1] === "services";
        block = topLevel[2]
          ? {
              name: topLevel[2] as string,
              isService: false,
              merges: [],
              entries: [],
            }
          : null;

        if (block) {
          blocks.push(block);
        }

        continue;
      }

      const service: RegExpExecArray | null = isInServices
        ? COMPOSE_SERVICE.exec(line)
        : null;

      if (service) {
        block = {
          name: service[1] as string,
          isService: true,
          merges: [],
          entries: [],
        };
        blocks.push(block);
        continue;
      }

      const merge: RegExpExecArray | null = block
        ? COMPOSE_MERGE.exec(line)
        : null;

      if (merge && block) {
        for (const alias of (merge[1] as string).matchAll(COMPOSE_ALIAS)) {
          block.merges.push(alias[1] as string);
        }

        continue;
      }

      const environment: RegExpExecArray | null = block
        ? COMPOSE_ENVIRONMENT_LINE.exec(line)
        : null;

      if (environment && block) {
        const target: string = environment[1] as string;
        const value: string = (environment[2] || "").trim();

        block.entries.push({
          target: target,
          sources: value === "" ? [target] : referencesIn(value),
        });
        continue;
      }

      for (const reference of referencesIn(line)) {
        own.add(reference);
      }
    }
  }

  return { own: own, blocks: blocks };
};

/*
 * ---------------------------------------------------------------------------
 * All of it.
 * ---------------------------------------------------------------------------
 */

export interface CodeReads {
  // Each name the Rust services' code reads, with the files (from the root) that name it.
  rust: Map<string, Set<string>>;
  // Those of them the Enterprise Edition's own code reads.
  enterprise: Set<string>;
  // The names nginx in the ingress image reads.
  nginx: Set<string>;
  compose: ComposeReads;
  // The names each program of this repository a compose service runs holds, by its folder.
  programs: Map<string, Set<string>>;
}

// The source files of a program of this repository: its code, not its tests or packages.
const programFilesOf: (dir: string) => Array<string> = (
  dir: string,
): Array<string> => {
  const files: Array<string> = [];

  if (!fs.existsSync(dir)) {
    return files;
  }

  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full: string = path.join(dir, entry.name);

    if (entry.isDirectory()) {
      if (!["node_modules", "build", "dist", "Tests"].includes(entry.name)) {
        files.push(...programFilesOf(full));
      }
    } else if (PROGRAM_SOURCE_FILE.test(entry.name)) {
      files.push(full);
    }
  }

  return files;
};

export const codeReadsOf: (root: string) => CodeReads = (
  root: string,
): CodeReads => {
  const rust: Map<string, Set<string>> = new Map();
  const enterprise: Set<string> = new Set();

  const addRead: (name: string, file: string) => void = (
    name: string,
    file: string,
  ): void => {
    const files: Set<string> = rust.get(name) || new Set();
    files.add(file);
    rust.set(name, files);
  };

  for (const file of serviceRustFilesOf(root)) {
    for (const name of namesInStrings(file.strings)) {
      addRead(name, file.file);

      if (file.file.startsWith(`${ENTERPRISE_CODE}/`)) {
        enterprise.add(name);
      }
    }
  }

  if (!fs.existsSync(path.join(root, ENTERPRISE_CODE))) {
    for (const name of namesInConfigText(
      readIfThere(path.join(root, ENTERPRISE_READS_FILE)) || "",
    )) {
      addRead(name, ENTERPRISE_READS_FILE);
      enterprise.add(name);
    }
  }

  const nginx: Set<string> = new Set();

  for (const file of NGINX_FILES) {
    for (const name of namesInConfigText(
      readIfThere(path.join(root, file)) || "",
    )) {
      nginx.add(name);
    }
  }

  const programs: Map<string, Set<string>> = new Map();

  for (const program of Object.values(COMPOSE_SERVICE_PROGRAMS)) {
    if (
      program === ComposeProgram.Services ||
      program === ComposeProgram.ThirdParty ||
      programs.has(program)
    ) {
      continue;
    }

    const names: Set<string> = new Set();

    for (const file of programFilesOf(path.join(root, program))) {
      for (const match of fs
        .readFileSync(file, "utf8")
        .matchAll(/\b[A-Z][A-Z0-9_]*[A-Z0-9]\b/g)) {
        names.add(match[0]);
      }
    }

    programs.set(program, names);
  }

  const compose: ComposeReads = composeReadsOf(
    COMPOSE_FILES.map((file: string): string => {
      return readIfThere(path.join(root, file)) || "";
    }),
  );
  const unknown: Array<string> = compose.blocks
    .filter((block: ComposeBlock): boolean => {
      return block.isService && !(block.name in COMPOSE_SERVICE_PROGRAMS);
    })
    .map((block: ComposeBlock): string => {
      return block.name;
    });

  if (unknown.length > 0) {
    throw new Error(
      `The compose files have services ReadByCode.ts does not know: ${Array.from(new Set(unknown)).join(", ")}. Say in COMPOSE_SERVICE_PROGRAMS what each runs, so the settings it is given are known to be read.`,
    );
  }

  return {
    rust: rust,
    enterprise: enterprise,
    nginx: nginx,
    compose: compose,
    programs: programs,
  };
};

/*
 * Names the Rust services name for a program they start, never as a
 * setting of their own: NODE_OPTIONS is handed on to the Node.js tools a
 * runbook or the code agent runs. Compose giving a container one of these
 * does not make the setting it is made from read.
 */
export const HANDED_TO_CHILD_PROGRAMS: ReadonlyArray<string> = ["NODE_OPTIONS"];

// Whether a OneUptime service's code reads `name` itself: the Rust services or nginx.
export const isReadByServices: (reads: CodeReads, name: string) => boolean = (
  reads: CodeReads,
  name: string,
): boolean => {
  return reads.rust.has(name) || reads.nginx.has(name);
};

// Whether the program a compose service runs reads `target`, a setting its container is given.
const isReadByProgram: (
  reads: CodeReads,
  program: ComposeProgram | string,
  target: string,
) => boolean = (
  reads: CodeReads,
  program: ComposeProgram | string,
  target: string,
): boolean => {
  if (program === ComposeProgram.ThirdParty) {
    return true;
  }

  if (program === ComposeProgram.Services) {
    return (
      !HANDED_TO_CHILD_PROGRAMS.includes(target) &&
      isReadByServices(reads, target)
    );
  }

  return reads.programs.get(program)?.has(target) || false;
};

/*
 * Whether anything OneUptime runs reads `name`: a service's code, Docker
 * Compose itself, or a container Compose hands it to under a name that
 * container's program reads. An x- block's settings are read when a
 * service that merges it reads them.
 */
export const isReadByCode: (reads: CodeReads, name: string) => boolean = (
  reads: CodeReads,
  name: string,
): boolean => {
  if (isReadByServices(reads, name) || reads.compose.own.has(name)) {
    return true;
  }

  const anchors: Map<string, ComposeBlock> = new Map();

  for (const block of reads.compose.blocks) {
    if (!block.isService) {
      anchors.set(block.name, block);
    }
  }

  // The x- blocks a service merges, those they merge too.
  const mergedBy: (block: ComposeBlock) => Array<ComposeBlock> = (
    block: ComposeBlock,
  ): Array<ComposeBlock> => {
    const all: Array<ComposeBlock> = [block];

    for (let index: number = 0; index < all.length; index++) {
      for (const alias of (all[index] as ComposeBlock).merges) {
        const anchor: ComposeBlock | undefined = anchors.get(alias);

        if (anchor && !all.includes(anchor)) {
          all.push(anchor);
        }
      }
    }

    return all;
  };

  for (const service of reads.compose.blocks) {
    if (!service.isService) {
      continue;
    }

    const program: ComposeProgram | string = COMPOSE_SERVICE_PROGRAMS[
      service.name
    ] as ComposeProgram | string;

    for (const block of mergedBy(service)) {
      for (const entry of block.entries) {
        if (
          entry.sources.includes(name) &&
          isReadByProgram(reads, program, entry.target)
        ) {
          return true;
        }
      }
    }
  }

  return false;
};
