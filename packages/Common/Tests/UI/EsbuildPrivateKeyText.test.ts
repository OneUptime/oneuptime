import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import zlib from "zlib";
import { UPLOADED_KEY_UNREADABLE_MESSAGE } from "../../Types/CustomDomain/UploadedCertificateRefusals";
import {
  CROWDSEC_CERTIFICATE_PLACEHOLDER,
  CROWDSEC_PRIVATE_KEY_PLACEHOLDER,
} from "../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";

/*
 * NO SCRIPT A BROWSER IS SENT SPELLS "PRIVATE KEY" (#21995).
 *
 * The Hosts and Networks pages of 18.7.6 stopped with "sy is not defined" in
 * a company whose security gateway takes private keys out of what passes
 * through it. The script those pages load held what an empty certificate
 * field shows beside what an empty private key field shows, and the gateway
 * took everything from the first's "-----BEGIN" to the second's "PRIVATE
 * KEY-----" for a key: the second's name went with it.
 *
 * Each production build now escapes the space between the two words
 * (Common/UI/esbuild-private-key-text.js). Built here with the real
 * createConfig() and build(), in production mode, from the module those pages
 * load, in a child process: esbuild refuses to load under Common's jsdom
 * jest environment (see EsbuildConfig.test.ts).
 */

interface PrivateKeyTextModule {
  PRIVATE_KEY_TEXT_PLUGIN_NAME: string;
  PRIVATE_KEY_TEXT: string;
  ESCAPED_PRIVATE_KEY_TEXT: string;
  escapePrivateKeyText: (bytes: Uint8Array) => Buffer | null;
  scriptsWithPrivateKeyText: (directory: string) => Array<string>;
}

const COMMON: string = path.resolve(__dirname, "..", "..");
const ESBUILD_CONFIG: string = path.join(COMMON, "UI", "esbuild-config.js");

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const PrivateKeyText: PrivateKeyTextModule = require(
  path.join(COMMON, "UI", "esbuild-private-key-text.js"),
) as PrivateKeyTextModule;

/*
 * What gateways take for a private key: the first is what the gateway of
 * #21995 took, the next two are the rules of two scanners many of them are
 * built on (gitleaks' private-key, TruffleHog's PrivateKey), the last the
 * words alone.
 */
const GATEWAY_OF_THE_REPORT: string =
  "from the first BEGIN to the next PRIVATE KEY";

const GATEWAYS: Array<{ name: string; source: string; flags: string }> = [
  {
    name: GATEWAY_OF_THE_REPORT,
    source: "-----BEGIN[\\s\\S]*?PRIVATE KEY-----",
    flags: "g",
  },
  {
    name: "gitleaks",
    source:
      "-----BEGIN[ A-Z0-9_-]{0,100}PRIVATE KEY(?: BLOCK)?-----[\\s\\S-]{64,}?KEY(?: BLOCK)?-----",
    flags: "gi",
  },
  {
    name: "TruffleHog",
    source:
      "-----\\s*?BEGIN[ A-Z0-9_-]*?PRIVATE KEY\\s*?-----[\\s\\S]*?----\\s*?END[ A-Z0-9_-]*? PRIVATE KEY\\s*?-----",
    flags: "gi",
  },
  {
    name: "the words alone",
    source: "(?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?",
    flags: "g",
  },
];

/*
 * What the Hosts, Networks and Kubernetes pages load: the products OneUptime
 * reads security alerts from, with what each field of a connection shows
 * while it is empty.
 */
const CONNECTORS: string = `
import {
  CROWDSEC_CERTIFICATE_PLACEHOLDER,
  CROWDSEC_PRIVATE_KEY_PLACEHOLDER,
  SecurityEventConnectorCatalog,
} from ${JSON.stringify(path.join(COMMON, "Types", "SecurityEvent", "Connectors", "SecurityEventConnectorCatalog.ts"))};

export const certificate = CROWDSEC_CERTIFICATE_PLACEHOLDER;
export const key = CROWDSEC_PRIVATE_KEY_PLACEHOLDER;
export const placeholders = [
  ...new Set(
    SecurityEventConnectorCatalog.flatMap((definition) => {
      return [...definition.configFields, ...definition.secretFields];
    })
      .map((field) => {
        return String(field.placeholder);
      })
      .filter((placeholder) => {
        return placeholder.startsWith("-----BEGIN");
      }),
  ),
].sort();
`;

// Every way a script can hold the words, and a part it loads lazily.
const EVERY_WAY: string = `
import { UPLOADED_KEY_UNREADABLE_MESSAGE } from ${JSON.stringify(path.join(COMMON, "Types", "CustomDomain", "UploadedCertificateRefusals.ts"))};
import words from "./Words.json";
export * from "./Connectors";

const kind = String(globalThis.oneuptimeTestKind || "RSA");

export const refusal = UPLOADED_KEY_UNREADABLE_MESSAGE;
export const template = \`-----BEGIN \${kind} PRIVATE KEY-----
...
-----END \${kind} PRIVATE KEY-----\`;
export const byName = { "PRIVATE KEY": "a private key" }["PRIVATE KEY"];
export const matched = /-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----/u.test(
  template,
);
export const translated = words;

export function lazy() {
  return import("./Lazy").then((loaded) => {
    return loaded.default;
  });
}
`;

const WORDS: Record<string, string> = {
  // What a language's chunk holds: a sentence of the server's, and its translation.
  [UPLOADED_KEY_UNREADABLE_MESSAGE]:
    "Der private Schlüssel konnte nicht gelesen werden: -----BEGIN PRIVATE KEY-----.",
};

// What a page reads of the connections: what the source says.
const CONNECTORS_AS_WRITTEN: Record<string, unknown> = {
  certificate: CROWDSEC_CERTIFICATE_PLACEHOLDER,
  key: CROWDSEC_PRIVATE_KEY_PLACEHOLDER,
  placeholders: [
    CROWDSEC_CERTIFICATE_PLACEHOLDER,
    CROWDSEC_PRIVATE_KEY_PLACEHOLDER,
  ],
};

const EVERY_WAY_AS_WRITTEN: Record<string, unknown> = {
  ...CONNECTORS_AS_WRITTEN,
  refusal: UPLOADED_KEY_UNREADABLE_MESSAGE,
  template:
    "-----BEGIN RSA PRIVATE KEY-----\n...\n-----END RSA PRIVATE KEY-----",
  byName: "a private key",
  matched: true,
  translated: WORDS,
};

interface Built {
  // The entry's script, as the build wrote it.
  script: string;
  // Each gateway's name, with whether it changed the script and what the page then read, or why it stopped.
  through: Record<
    string,
    {
      changed: boolean;
      reads: Record<string, unknown> | null;
      stopped: string | null;
    }
  >;
}

let fixture: string = "";

/*
 * Builds one entry of the fixture as a frontend's production build does, in
 * one script, sends it through each gateway, and runs what comes out.
 * withoutPlugin: as the builds were until #21995.
 */
const buildThroughGateways: (options: {
  entry: string;
  withoutPlugin: boolean;
}) => Built = (options: { entry: string; withoutPlugin: boolean }): Built => {
  const script: string = `
      const path = require("path");
      const configModule = require(${JSON.stringify(ESBUILD_CONFIG)});
      const esbuild = require(require.resolve("esbuild", {
        paths: [path.dirname(${JSON.stringify(ESBUILD_CONFIG)})],
      }));
      const config = configModule.createConfig({
        serviceName: "Dashboard",
        publicPath: "/dashboard/dist/",
        entryPoint: ${JSON.stringify(path.join(fixture, "src", options.entry))},
        outdir: ${JSON.stringify(path.join(fixture, "in-memory"))},
      });

      config.write = false;
      config.splitting = false;
      config.logLevel = "silent";

      if (${JSON.stringify(options.withoutPlugin)}) {
        config.plugins = config.plugins.filter((plugin) => {
          return plugin.name !== ${JSON.stringify(PrivateKeyText.PRIVATE_KEY_TEXT_PLUGIN_NAME)};
        });
      }

      const read = async (text) => {
        try {
          const page = await import(
            "data:text/javascript;base64," + Buffer.from(text).toString("base64")
          );
          const { lazy, ...reads } = page;

          return { reads: reads, stopped: null };
        } catch (error) {
          return { reads: null, stopped: error.name + ": " + error.message };
        }
      };

      (async () => {
        const result = await esbuild.build(config);
        const script = result.outputFiles.find((file) => {
          return file.path.endsWith(".js");
        }).text;
        const through = {};

        for (const gateway of ${JSON.stringify(GATEWAYS)}) {
          const sent = script.replace(
            new RegExp(gateway.source, gateway.flags),
            "[REDACTED: private key]",
          );

          through[gateway.name] = {
            changed: sent !== script,
            ...(await read(sent)),
          };
        }

        console.log(JSON.stringify({ script, through }));
      })().catch((error) => {
        console.error(error);
        process.exitCode = 1;
      });
    `;

  return JSON.parse(
    childProcess.execFileSync(process.execPath, ["-e", script], {
      cwd: COMMON,
      env: { ...process.env, NODE_ENV: "production" },
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
      timeout: 120000,
    }),
  ) as Built;
};

// Runs the real build() over the fixture, and returns the folder it wrote.
const buildToDisk: (nodeEnv: "production" | "development") => string = (
  nodeEnv: "production" | "development",
): string => {
  const outdir: string = path.join(fixture, nodeEnv, "dist");

  childProcess.execFileSync(
    process.execPath,
    [
      "-e",
      `
      const c = require(${JSON.stringify(ESBUILD_CONFIG)});

      c.build(
        c.createConfig({
          serviceName: "Dashboard",
          publicPath: "/dashboard/dist/",
          entryPoint: ${JSON.stringify(path.join(fixture, "src", "Index.ts"))},
          outdir: ${JSON.stringify(outdir)},
        }),
        "Dashboard",
      );
      `,
    ],
    {
      cwd: COMMON,
      env: { ...process.env, NODE_ENV: nodeEnv },
      encoding: "utf8",
      timeout: 120000,
    },
  );

  return outdir;
};

const scriptsIn: (directory: string) => Array<string> = (
  directory: string,
): Array<string> => {
  return fs.readdirSync(directory).filter((name: string) => {
    return name.endsWith(".js");
  });
};

beforeAll(() => {
  fixture = fs.mkdtempSync(path.join(os.tmpdir(), "private-key-text-"));
  fs.mkdirSync(path.join(fixture, "src"));
  fs.writeFileSync(path.join(fixture, "src", "Connectors.ts"), CONNECTORS);
  fs.writeFileSync(path.join(fixture, "src", "Index.ts"), EVERY_WAY);
  fs.writeFileSync(
    path.join(fixture, "src", "Words.json"),
    JSON.stringify(WORDS),
  );
  fs.writeFileSync(
    path.join(fixture, "src", "Lazy.ts"),
    'export default "-----BEGIN OPENSSH PRIVATE KEY-----";\n',
  );
});

afterAll(() => {
  fs.rmSync(fixture, { recursive: true, force: true });
});

describe("a production script through a gateway that takes private keys out", () => {
  let before: Built;
  let connectors: Built;
  let everyWay: Built;

  beforeAll(() => {
    before = buildThroughGateways({
      entry: "Connectors.ts",
      withoutPlugin: true,
    });
    connectors = buildThroughGateways({
      entry: "Connectors.ts",
      withoutPlugin: false,
    });
    everyWay = buildThroughGateways({
      entry: "Index.ts",
      withoutPlugin: false,
    });
  }, 240000);

  test("stopped the page as in #21995 while the script spelled the words", () => {
    const stopped: { changed: boolean; stopped: string | null } | undefined =
      before.through[GATEWAY_OF_THE_REPORT];

    // The name of the private key's placeholder went with the certificate's.
    expect(before.script).toContain(CROWDSEC_PRIVATE_KEY_PLACEHOLDER);
    expect(stopped?.changed).toBe(true);
    expect(stopped?.stopped).toMatch(/^ReferenceError: \S+ is not defined$/);
  });

  test("comes out as it went in, whatever the gateway looks for, and shows what its source says", () => {
    for (const { name } of GATEWAYS) {
      expect([name, connectors.through[name]]).toEqual([
        name,
        { changed: false, reads: CONNECTORS_AS_WRITTEN, stopped: null },
      ]);
      expect([name, everyWay.through[name]]).toEqual([
        name,
        { changed: false, reads: EVERY_WAY_AS_WRITTEN, stopped: null },
      ]);
    }
  });

  test("differs from the script it was by the escapes alone", () => {
    expect(connectors.script).not.toContain(PrivateKeyText.PRIVATE_KEY_TEXT);
    expect(
      connectors.script
        .split(PrivateKeyText.ESCAPED_PRIVATE_KEY_TEXT)
        .join(PrivateKeyText.PRIVATE_KEY_TEXT),
    ).toBe(before.script);
  });
});

describe("the files build() writes", () => {
  test("hold the words in no script, nor in what is sent in a script's place", () => {
    const dist: string = buildToDisk("production");
    const scripts: Array<string> = scriptsIn(dist);
    let encoded: number = 0;

    // The entry, and the part it loads lazily.
    expect(scripts.length).toBeGreaterThan(1);
    expect(PrivateKeyText.scriptsWithPrivateKeyText(dist)).toEqual([]);

    for (const name of scripts) {
      const script: string = fs.readFileSync(path.join(dist, name), "utf8");

      for (const [suffix, decode] of [
        [".br", zlib.brotliDecompressSync],
        [".gz", zlib.gunzipSync],
      ] as Array<[string, (bytes: Buffer) => Buffer]>) {
        const file: string = path.join(dist, `${name}${suffix}`);

        if (fs.existsSync(file)) {
          encoded++;
          expect([
            name,
            suffix,
            decode(fs.readFileSync(file)).toString("utf8"),
          ]).toEqual([name, suffix, script]);
        }
      }
    }

    // The entry is long enough to be compressed, both ways.
    expect(encoded).toBeGreaterThanOrEqual(2);
  }, 120000);

  test("keep them in a development build, which no gateway reads", () => {
    const dist: string = buildToDisk("development");

    expect(
      PrivateKeyText.scriptsWithPrivateKeyText(dist).length,
    ).toBeGreaterThan(1);
  }, 120000);
});

describe("escapePrivateKeyText", () => {
  const escape: (script: string) => string | null = (
    script: string,
  ): string | null => {
    const escaped: Buffer | null = PrivateKeyText.escapePrivateKeyText(
      Buffer.from(script, "utf8"),
    );

    return escaped ? escaped.toString("utf8") : null;
  };

  test("escapes every one of them, and leaves every other letter alone", () => {
    expect(
      escape('a="-----BEGIN PRIVATE KEY-----",b="Schlüssel →",c=/PRIVATE KEY/'),
    ).toBe(
      'a="-----BEGIN PRIVATE\\x20KEY-----",b="Schlüssel →",c=/PRIVATE\\x20KEY/',
    );
  });

  test("leaves a script without them as it is, and what it escaped once", () => {
    expect(escape('a="Paste the private key"')).toBeNull();
    expect(escape('a="PRIVATE\\x20KEY"')).toBeNull();
  });

  test("reads the bytes it is given, not the whole of the memory they lie in", () => {
    const memory: Buffer = Buffer.from("PRIVATE KEY|a=1|PRIVATE KEY", "utf8");

    expect(
      PrivateKeyText.escapePrivateKeyText(memory.subarray(12, 15)),
    ).toBeNull();
  });
});

describe("scriptsWithPrivateKeyText", () => {
  test("names the scripts that spell the words, and no other file", () => {
    const directory: string = path.join(fixture, "named");

    fs.mkdirSync(path.join(directory, "assets"), { recursive: true });
    fs.writeFileSync(path.join(directory, "b.js"), 'a="PRIVATE KEY"');
    fs.writeFileSync(path.join(directory, "a.js"), 'a="PRIVATE\\x20KEY"');
    fs.writeFileSync(path.join(directory, "metafile.json"), '"PRIVATE KEY"');
    fs.writeFileSync(
      path.join(directory, "assets", "worker.mjs"),
      "x=/PRIVATE KEY/",
    );

    expect(PrivateKeyText.scriptsWithPrivateKeyText(directory)).toEqual([
      "assets/worker.mjs",
      "b.js",
    ]);
  });
});
