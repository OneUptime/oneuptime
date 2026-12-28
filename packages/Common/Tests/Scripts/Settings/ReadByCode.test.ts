import fs from "fs";
import os from "os";
import path from "path";
import { describe, expect, test } from "@jest/globals";
import {
  CodeReads,
  ComposeProgram,
  ENTERPRISE_READS_FILE,
  RustToken,
  RustTokenKind,
  cargoDependenciesOf,
  codeReadsOf,
  composeReadsOf,
  isReadByCode,
  isTestOnlyAttribute,
  lexRust,
  namesInConfigText,
  namesInStrings,
  rustFileCode,
  serviceCratesOf,
  serviceRustFilesOf,
  testOnlyOptionalDependenciesOf,
} from "../../../../../Scripts/Settings/Config/ReadByCode";
import {
  SettingsReadByCode,
  settingsReadByCode,
} from "../../../../../Scripts/Settings/Config/SettingFilesOnDisk";
import { SETTINGS_NO_LONGER_READ } from "../../../../../Scripts/Settings/Config/NoLongerRead";
import { SETTING_GROUPS } from "../../../../../Scripts/Settings/Config/Settings";
import {
  SettingNotRead,
  renderReadByEnterprise,
} from "../../../../../Scripts/Settings/Config/SettingFiles";
import {
  SettingDefinition,
  SettingType,
} from "../../../Types/Configuration/Setting";

/*
 * What OneUptime's code reads of its settings (#14400), from the code
 * itself: Scripts/Settings/Config/ReadByCode.ts. npm run generate-settings
 * writes what the Rust services read and what nothing reads from it, so a
 * setting the code stops reading is known the day it stops.
 */

const REPOSITORY_ROOT: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "..",
);

const stringsOf: (tokens: ReadonlyArray<RustToken>) => Array<string> = (
  tokens: ReadonlyArray<RustToken>,
): Array<string> => {
  return tokens
    .filter((token: RustToken): boolean => {
      return token.kind === RustTokenKind.String;
    })
    .map((token: RustToken): string => {
      return token.text;
    });
};

// A folder of its own with `files` in it, for one test.
const folderWith: (files: Record<string, string>) => string = (
  files: Record<string, string>,
): string => {
  const root: string = fs.mkdtempSync(path.join(os.tmpdir(), "read-by-code-"));

  for (const [file, text] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
    fs.writeFileSync(path.join(root, file), text);
  }

  return root;
};

describe("Rust's strings", () => {
  test("are read from every kind of string literal, and never from a comment, a character or a lifetime", () => {
    const tokens: Array<RustToken> = lexRust(
      [
        '// "IN_A_COMMENT"',
        '/* "IN_A_BLOCK" /* nested "DEEPER" */ still "INSIDE" */',
        'let a = "PLAIN";',
        'let b = r#"RAW "QUOTED" TEXT"#;',
        'let c = br"BYTES";',
        'let d = b"BYTE_STRING";',
        "let e = 'x'; let f = '\\''; let g: &'static str = \"AFTER_LIFETIME\";",
        'let h = "ESCAPED \\" QUOTE";',
        "let i = 1..2; let j = 0x1F_u8;",
        '/// a doc comment with "DOC_NAME"',
      ].join("\n"),
    );

    expect(stringsOf(tokens)).toEqual([
      "PLAIN",
      'RAW "QUOTED" TEXT',
      "BYTES",
      "BYTE_STRING",
      "AFTER_LIFETIME",
      'ESCAPED \\" QUOTE',
    ]);
  });

  test("a raw identifier is no raw string", () => {
    expect(stringsOf(lexRust('let r#type = "NAME";'))).toEqual(["NAME"]);
  });
});

describe("what a Rust file compiles outside tests", () => {
  test("leaves out a test module, a test and an item for the testkit, and keeps what is not for tests", () => {
    const code: ReturnType<typeof rustFileCode> = rustFileCode(
      [
        'const READ: &str = "READ_HERE";',
        "#[cfg(test)]",
        "mod tests {",
        '    const ONLY_IN_TESTS: &str = "TEST_ONLY";',
        "}",
        '#[cfg(any(test, feature = "testkit"))]',
        'pub fn fake() -> &\'static str { "FAKE_ONLY" }',
        "#[cfg(not(test))]",
        'fn real() -> &\'static str { "NOT_TEST" }',
        "#[test]",
        'fn a_test() { assert_eq!("IN_A_TEST", "IN_A_TEST"); }',
        'fn after() -> &\'static str { "AFTER" }',
        "struct S {",
        "    #[cfg(test)]",
        "    field: u8,",
        '    other: &\'static str, // "NOT_A_STRING"',
        "}",
        '#[serde(rename = "IN_AN_ATTRIBUTE")]',
        "struct T;",
      ].join("\n"),
    );

    expect(code.strings).toEqual(["READ_HERE", "NOT_TEST", "AFTER"]);
  });

  test("a file that is all tests compiles nothing", () => {
    expect(
      rustFileCode('#![cfg(test)]\nconst A: &str = "TEST_FILE";').strings,
    ).toEqual([]);
  });

  test("names the modules it declares in files of their own, with their #[path], and not those for tests", () => {
    const code: ReturnType<typeof rustFileCode> = rustFileCode(
      [
        "pub mod config;",
        "mod inline { mod child; }",
        '#[path = "data/catalog.rs"]',
        "mod catalog;",
        "#[cfg(test)]",
        "mod tests;",
        '#[cfg(feature = "testing")]',
        "pub mod fakes;",
      ].join("\n"),
    );

    expect(code.modules).toEqual([
      { name: "config", pathAttribute: null, inline: [] },
      { name: "child", pathAttribute: null, inline: ["inline"] },
      { name: "catalog", pathAttribute: "data/catalog.rs", inline: [] },
    ]);
  });

  test("knows the attributes that make an item test-only", () => {
    const attribute: (text: string) => boolean = (text: string): boolean => {
      return isTestOnlyAttribute(lexRust(text));
    };

    expect(attribute("test")).toBe(true);
    expect(attribute("tokio::test")).toBe(true);
    expect(attribute("cfg(test)")).toBe(true);
    expect(attribute('cfg(all(test, feature = "server"))')).toBe(true);
    expect(attribute('cfg(any(test, feature = "testkit"))')).toBe(true);
    expect(attribute('cfg(feature = "testing")')).toBe(true);
    expect(attribute("cfg(not(test))")).toBe(false);
    expect(attribute('cfg(any(test, feature = "server"))')).toBe(false);
    expect(attribute("cfg(unix)")).toBe(false);
    expect(attribute("derive(Debug)")).toBe(false);
  });
});

describe("the names a file's strings make", () => {
  test("are each string that is a name, and each a template there builds from one, two deep", () => {
    expect(
      Array.from(
        namesInStrings([
          "DATABASE_HOST",
          "not a name",
          "{prefix}_PER_IP_PER_WINDOW",
          "IDENTITY_LOGIN_RATE_LIMIT",
          "VALKEY_{suffix}",
          "SENTINELS",
          "{}",
          "{name}_FILE",
        ]),
      ),
    ).toEqual(
      expect.arrayContaining([
        "DATABASE_HOST",
        "IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW",
        "VALKEY_SENTINELS",
        "DATABASE_HOST_FILE",
        "VALKEY_SENTINELS_FILE",
      ]),
    );
  });

  test("a template with no name's letters in it builds nothing", () => {
    expect(Array.from(namesInStrings(["{a}{b}", "{value}", "ID"]))).toEqual([
      "ID",
    ]);
  });
});

describe("nginx's and Docker Compose's reads", () => {
  test("nginx reads the names outside its comments", () => {
    expect(
      Array.from(
        namesInConfigText(
          "# NOT_READ in a comment\nlisten ${NGINX_LISTEN_ADDRESS}:${ONEUPTIME_HTTP_PORT};",
        ),
      ),
    ).toEqual(["NGINX_LISTEN_ADDRESS", "ONEUPTIME_HTTP_PORT"]);
  });

  test("Compose hands each service its settings, under their names there, with what each x- block it merges holds", () => {
    const compose: ReturnType<typeof composeReadsOf> = composeReadsOf([
      [
        "x-common: &common",
        "  DATABASE_HOST: ${DATABASE_HOST}",
        "x-by-name: &by-name",
        "  LOG_LEVEL:",
        "services:",
        "  app:",
        "    image: oneuptime/app:${APP_TAG}",
        "    environment:",
        "      <<: [*common, *by-name]",
        "      PROBE_NAME: ${GLOBAL_PROBE_1_NAME}",
        "      # COMMENTED: ${NOT_READ}",
        "    command: echo $$CONTAINER_OWN",
      ].join("\n"),
    ]);

    expect(Array.from(compose.own)).toEqual(["APP_TAG"]);
    expect(compose.blocks).toEqual([
      {
        name: "common",
        isService: false,
        merges: [],
        entries: [{ target: "DATABASE_HOST", sources: ["DATABASE_HOST"] }],
      },
      {
        name: "by-name",
        isService: false,
        merges: [],
        entries: [{ target: "LOG_LEVEL", sources: ["LOG_LEVEL"] }],
      },
      {
        name: "app",
        isService: true,
        merges: ["common", "by-name"],
        entries: [{ target: "PROBE_NAME", sources: ["GLOBAL_PROBE_1_NAME"] }],
      },
    ]);
  });

  test("a setting is read when Compose hands it on under a name the program there reads, and not when that program reads none", () => {
    const reads: CodeReads = {
      rust: new Map([
        ["PROBE_NAME", new Set(["rust/crates/ou-probe/src/config.rs"])],
      ]),
      enterprise: new Set(),
      nginx: new Set(),
      programs: new Map([
        ["packages/BrowserRunner/src", new Set(["MAX_DISK"])],
      ]),
      compose: composeReadsOf([
        [
          "services:",
          "  probe-1:",
          "    environment:",
          "      PROBE_NAME: ${GLOBAL_PROBE_1_NAME}",
          "      PROBE_OLD_KNOB: ${GLOBAL_PROBE_1_OLD_KNOB}",
          "  browser-runner:",
          "    environment:",
          "      MAX_DISK: ${GLOBAL_PROBE_1_MAX_DISK}",
          "  clamav:",
          "    environment:",
          "      CLAMAV_NO_FRESHCLAMD: ${CLAMAV_DISABLE_FRESHCLAM:-false}",
        ].join("\n"),
      ]),
    };

    expect(isReadByCode(reads, "GLOBAL_PROBE_1_NAME")).toBe(true);
    expect(isReadByCode(reads, "GLOBAL_PROBE_1_OLD_KNOB")).toBe(false);
    expect(isReadByCode(reads, "GLOBAL_PROBE_1_MAX_DISK")).toBe(true);
    // Another image's program reads what it is given.
    expect(isReadByCode(reads, "CLAMAV_DISABLE_FRESHCLAM")).toBe(true);
    expect(ComposeProgram.ThirdParty).toBe("third-party");
  });
});

describe("the crates the services are built from", () => {
  test("are the binaries and the crates they depend on by path, without the tooling's or what only tests link", () => {
    const root: string = folderWith({
      "rust/Cargo.toml": [
        "[workspace]",
        "[workspace.dependencies]",
        'ou-a = { path = "crates/ou-a" }',
        'ou-ops = { path = "crates/ou-ops" }',
        'ou-test-only = { path = "crates/ou-test-only" }',
      ].join("\n"),
      "rust/bins/oneuptime/Cargo.toml": [
        "[dependencies]",
        "ou-a.workspace = true",
        "ou-ops.workspace = true",
        "[dev-dependencies]",
        "ou-test-only.workspace = true",
      ].join("\n"),
      "rust/bins/oneuptime/src/main.rs":
        'mod run;\nconst A: &str = "MAIN_READS";',
      "rust/bins/oneuptime/src/run.rs": 'const B: &str = "RUN_READS";',
      "rust/crates/ou-a/Cargo.toml": "[dependencies]\n",
      "rust/crates/ou-a/src/lib.rs":
        'pub mod inner;\n#[cfg(test)]\nmod tests;\nconst C: &str = "LIB_READS";',
      "rust/crates/ou-a/src/inner/mod.rs": "mod leaf;",
      "rust/crates/ou-a/src/inner/leaf.rs": 'const D: &str = "LEAF_READS";',
      "rust/crates/ou-a/src/tests.rs": 'const E: &str = "TESTS_READ";',
      "rust/crates/ou-ops/Cargo.toml": "[dependencies]\n",
      "rust/crates/ou-ops/src/lib.rs": 'const F: &str = "TOOLING_READS";',
      "rust/crates/ou-test-only/Cargo.toml": "[dependencies]\n",
      "rust/crates/ou-test-only/src/lib.rs": 'const G: &str = "DEV_ONLY";',
    });

    expect(
      serviceCratesOf(root).map((crate: { name: string }): string => {
        return crate.name;
      }),
    ).toEqual(["oneuptime", "ou-a"]);
    expect(
      serviceRustFilesOf(root).map(
        (file: { file: string; strings: Array<string> }): string => {
          return `${file.file}: ${file.strings.join(",")}`;
        },
      ),
    ).toEqual([
      "rust/bins/oneuptime/src/main.rs: MAIN_READS",
      "rust/bins/oneuptime/src/run.rs: RUN_READS",
      "rust/crates/ou-a/src/inner/leaf.rs: LEAF_READS",
      "rust/crates/ou-a/src/inner/mod.rs: ",
      "rust/crates/ou-a/src/lib.rs: LIB_READS",
    ]);
  });

  test("a Cargo.toml's linked dependencies are its [dependencies], by path or from the workspace", () => {
    expect(
      cargoDependenciesOf(
        [
          "[package]",
          'name = "x"',
          "[dependencies]",
          'a = { path = "../a" } # a comment',
          "b.workspace = true",
          'c = "1"',
          "[target.'cfg(unix)'.dependencies]",
          "d = { workspace = true }",
          "[dev-dependencies]",
          "e.workspace = true",
        ].join("\n"),
      ),
    ).toEqual([
      { name: "a", isFromWorkspace: false, path: "../a" },
      { name: "b", isFromWorkspace: true, path: null },
      { name: "c", isFromWorkspace: false, path: null },
      { name: "d", isFromWorkspace: true, path: null },
    ]);
  });

  test("an optional dependency only a test feature turns on is not linked by the services", () => {
    const toml: string = [
      "[features]",
      'testing = ["ou-db-pg/testing", "dep:ou-testkit"]',
      'server = ["dep:reqwest", "ou-db-pg"]',
      "[dependencies]",
      "ou-testkit = { workspace = true, optional = true }",
      "reqwest = { workspace = true, optional = true }",
      "ou-db-pg = { workspace = true, optional = true }",
    ].join("\n");

    expect(Array.from(testOnlyOptionalDependenciesOf(toml))).toEqual([
      "ou-testkit",
    ]);
  });

  test("in this repository, are the server's, the Runner's and the ingress's, without the tooling", () => {
    const names: Array<string> = serviceCratesOf(REPOSITORY_ROOT).map(
      (crate: { name: string }): string => {
        return crate.name;
      },
    );

    expect(names).toEqual(
      expect.arrayContaining([
        "oneuptime",
        "oneuptime-runner",
        "oneuptime-ingress",
        "ou-app",
        "ou-config",
        "ou-probe",
      ]),
    );
    expect(names).not.toContain("ou-ops");
    expect(names).not.toContain("ou-codegen");
    expect(names).not.toContain("ou-cli");
    expect(names).not.toContain("ou-testkit");
  });
});

/*
 * Core is built and tested without ee/ (Common Test removes it, and this
 * suite runs in the Enterprise Edition Test with ee/ there too), and the
 * files made from the code must be the same either way: without this, 35
 * settings only the Enterprise Edition reads were ones nothing reads.
 */
describe("a checkout without the Enterprise Edition", () => {
  const checkout: () => string = (): string => {
    return folderWith({
      "rust/Cargo.toml": "[workspace]",
      "rust/bins/oneuptime/Cargo.toml": "[dependencies]\n",
      "rust/bins/oneuptime/src/main.rs": 'const A: &str = "BOTH_READ";',
      "ee/Rust/Cargo.toml": "[workspace]",
      "ee/Rust/oneuptime-enterprise/Cargo.toml": "[dependencies]\n",
      "ee/Rust/oneuptime-enterprise/src/main.rs":
        'const B: &str = "BOTH_READ";\nconst C: &str = "ENTERPRISE_READS";',
      [ENTERPRISE_READS_FILE]: renderReadByEnterprise(["FORMERLY_READ"]),
    });
  };

  test("reads what the Enterprise Edition reads from the list npm run generate-settings wrote where it is", () => {
    const root: string = checkout();
    const there: CodeReads = codeReadsOf(root);

    // Where ee/ is there, its code says what it reads, never the list.
    expect(Array.from(there.rust.keys()).sort()).toEqual([
      "BOTH_READ",
      "ENTERPRISE_READS",
    ]);
    expect(Array.from(there.enterprise).sort()).toEqual([
      "BOTH_READ",
      "ENTERPRISE_READS",
    ]);

    fs.writeFileSync(
      path.join(root, ENTERPRISE_READS_FILE),
      renderReadByEnterprise(Array.from(there.enterprise)),
    );
    fs.rmSync(path.join(root, "ee"), { recursive: true });

    const gone: CodeReads = codeReadsOf(root);

    expect(Array.from(gone.rust.keys()).sort()).toEqual(
      Array.from(there.rust.keys()).sort(),
    );
    expect(Array.from(gone.enterprise).sort()).toEqual(
      Array.from(there.enterprise).sort(),
    );
  });

  test("in this repository, a setting only the Enterprise Edition reads is read, with ee/ there or not", () => {
    const byCode: SettingsReadByCode = settingsReadByCode(REPOSITORY_ROOT);

    for (const name of [
      "ENTERPRISE_LICENSE_TOKEN",
      "ENTERPRISE_MARKETPLACE",
      "HELP_AND_SUPPORT_CHAT",
    ]) {
      expect(byCode.readByEnterprise).toContain(name);
      expect(byCode.read).toContain(name);
      expect(
        byCode.notRead.map((setting: SettingNotRead): string => {
          return setting.name;
        }),
      ).not.toContain(name);
    }
  });
});

describe("what OneUptime's code reads of its settings", () => {
  const byCode: SettingsReadByCode = settingsReadByCode(REPOSITORY_ROOT);

  test("the Rust services read their datastores, their address and their secrets", () => {
    expect(byCode.read).toEqual(
      expect.arrayContaining([
        "DATABASE_HOST",
        "CLICKHOUSE_HOST",
        "HOST",
        "ENCRYPTION_SECRET",
        "DATABASE_MAX_OPEN_CONNECTIONS",
      ]),
    );
  });

  test("nothing reads a setting of NoLongerRead.ts, and none is in the list of settings too", () => {
    const listed: Set<string> = new Set(
      SETTING_GROUPS.flatMap(
        (group: { settings: ReadonlyArray<SettingDefinition> }) => {
          return group.settings.map((setting: SettingDefinition): string => {
            return setting.name;
          });
        },
      ),
    );

    for (const setting of SETTINGS_NO_LONGER_READ) {
      expect({ name: setting.name, listed: listed.has(setting.name) }).toEqual({
        name: setting.name,
        listed: false,
      });
      expect({
        name: setting.name,
        read: byCode.reads.rust.has(setting.name),
      }).toEqual({ name: setting.name, read: false });
    }

    const notRead: Array<string> = byCode.notRead
      .filter((setting: SettingNotRead): boolean => {
        return !setting.isListed;
      })
      .map((setting: SettingNotRead): string => {
        return setting.name;
      });

    expect(notRead.sort()).toEqual(
      SETTINGS_NO_LONGER_READ.map((setting: { name: string }): string => {
        return setting.name;
      }).sort(),
    );
  });

  test("a setting in NoLongerRead.ts that the list holds, or the code reads, stops npm run generate-settings", () => {
    const listedSetting: SettingDefinition = {
      name: "DATABASE_HOST",
      type: SettingType.String,
      description: "The database's host.",
    };

    expect(() => {
      return settingsReadByCode(REPOSITORY_ROOT, {
        groups: [
          {
            id: "example",
            title: "Example",
            template: SETTING_GROUPS[0]!.template,
            settings: [listedSetting],
          },
        ],
        noLongerRead: [
          {
            name: "DATABASE_HOST",
            why: "It is read.",
            lastShippedIn: "18.7.0",
          },
        ],
      });
    }).toThrow(
      /DATABASE_HOST is in NoLongerRead\.ts and in the list of settings[\s\S]*DATABASE_HOST is in NoLongerRead\.ts, and the code reads it/,
    );
  });

  test("a service of the compose files says what it runs", () => {
    expect(() => {
      return codeReadsOf(REPOSITORY_ROOT);
    }).not.toThrow();
  });
});
