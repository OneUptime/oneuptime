"use strict";

/**
 * Your own certificate authority on Docker Compose, with one setting
 * (#12974).
 *
 * npm run doctor told Docker Compose operators to set NODE_EXTRA_CA_CERTS in
 * config.env, which Docker Compose passes to no container (and which named a
 * path on the host besides), and flagged NODE_TLS_REJECT_UNAUTHORIZED=0
 * there, which reaches no container either. Operators who followed the
 * advice ended where they started.
 *
 * TRUSTED_CA_CERTIFICATES_FILE in config.env now names a PEM file on the
 * server. docker-compose.base.yml mounts it read-only in the app, the
 * ingress, both probes and the global Runner, and points NODE_EXTRA_CA_CERTS
 * at it; the worker, critical worker and telemetry writer of the scale
 * overlay extend the app. npm start and npm run doctor check the file before
 * Docker mounts it.
 *
 * The certificates are made with openssl when the suite starts.
 */

const { execFileSync, spawnSync } = require("child_process");
const { X509Certificate } = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  CONTAINER_PATH,
  DOCS_URL,
  EXPIRY_WARN_DAYS,
  SETTING,
  tlsSettingInConfigFindings,
  trustedCaFileFindings,
  trustedCaFileOf,
} = require("../../Scripts/Install/TrustedCaCertificates");
const {
  knownSettingNames,
  settingNameFindings,
} = require("../../Scripts/Install/ConfigSettings");
const { run } = require("../../Scripts/Install/Preflight");
const {
  hasDockerCompose,
  readCompose,
  renderCompose,
} = require("./Utils/ComposePorts");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const DAY = 24 * 60 * 60 * 1000;
const STAND_IN = "./certs/README.md";
const SERVICES = [
  "app",
  "ingress",
  "probe-1",
  "probe-2",
  "global-runner",
  "sip-voice-gateway",
];

let workDir;
let rootPem;
let proxyPem;
let soonPem;
let rootKey;

const openssl = (args) => {
  execFileSync("openssl", args, { cwd: workDir, stdio: "pipe" });
};

const makeCa = (name, subject, days) => {
  openssl([
    "req",
    "-x509",
    "-newkey",
    "ec",
    "-pkeyopt",
    "ec_paramgen_curve:prime256v1",
    "-nodes",
    "-keyout",
    `${name}.key`,
    "-out",
    `${name}.pem`,
    "-days",
    String(days),
    "-subj",
    subject,
    "-addext",
    "basicConstraints=critical,CA:TRUE",
  ]);

  return fs.readFileSync(path.join(workDir, `${name}.pem`), "utf8");
};

// A file of the work folder, readable by everyone as a copied certificate is.
const write = (name, contents, mode) => {
  const file = path.join(workDir, name);

  fs.writeFileSync(file, contents);
  fs.chmodSync(file, mode === undefined ? 0o644 : mode);

  return file;
};

const settingsWith = (value) => {
  return new Map([[SETTING, value]]);
};

const findingsFor = (file, now) => {
  return trustedCaFileFindings({
    settings: settingsWith(file),
    cwd: workDir,
    now: now,
  });
};

// The day a certificate expires, as the findings write it.
const expiryDayOf = (pem) => {
  return new Date(new X509Certificate(pem).validTo).toISOString().slice(0, 10);
};

beforeAll(() => {
  workDir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-trusted-ca-"));
  rootPem = makeCa("root", "/O=Example Corp/CN=Example Corp Root CA", 400);
  proxyPem = makeCa("proxy", "/CN=Example Proxy CA", 800);
  soonPem = makeCa("soon", "/CN=Example Soon CA", 10);
  rootKey = fs.readFileSync(path.join(workDir, "root.key"), "utf8");
});

afterAll(() => {
  fs.rmSync(workDir, { recursive: true, force: true });
});

describe("trustedCaFileFindings: the file TRUSTED_CA_CERTIFICATES_FILE names", () => {
  test("says nothing when config.env names none", () => {
    for (const settings of [new Map(), settingsWith(""), settingsWith("  ")]) {
      expect(
        trustedCaFileFindings({ settings: settings, cwd: workDir }),
      ).toEqual([]);
    }
  });

  test("a good file: one line, how many it trusts and when the first expires", () => {
    const file = write("bundle.pem", `${proxyPem}${rootPem}`);

    expect(findingsFor(file)).toEqual([
      {
        id: "trusted-ca-file-valid",
        level: "ok",
        message: `OneUptime trusts 2 certificate authorities of your own, from ${file} (TRUSTED_CA_CERTIFICATES_FILE); the first to expire does on ${expiryDayOf(rootPem)}.`,
        fix: null,
      },
    ]);
  });

  test("finds the file as Docker Compose does: from the OneUptime folder, or the home folder after ~/", () => {
    expect(
      trustedCaFileOf(settingsWith("certs/ca.pem"), "/opt/oneuptime"),
    ).toBe("/opt/oneuptime/certs/ca.pem");
    expect(
      trustedCaFileOf(settingsWith("./certs/ca.pem"), "/opt/oneuptime"),
    ).toBe("/opt/oneuptime/certs/ca.pem");
    expect(
      trustedCaFileOf(settingsWith("/etc/ssl/corp-ca.pem"), "/opt/oneuptime"),
    ).toBe("/etc/ssl/corp-ca.pem");
    expect(trustedCaFileOf(settingsWith("~/ca.pem"), "/opt/oneuptime")).toBe(
      path.join(os.homedir(), "ca.pem"),
    );
    expect(trustedCaFileOf(settingsWith(""), "/opt/oneuptime")).toBeNull();

    write("relative.pem", rootPem);
    expect(
      trustedCaFileFindings({
        settings: settingsWith("./relative.pem"),
        cwd: workDir,
      })[0].message,
    ).toContain(`from ${path.join(workDir, "relative.pem")} (`);
  });

  test("stops npm start when the file is not there, is a folder, or holds no certificate", () => {
    const missing = path.join(workDir, "missing.pem");
    const keyOnly = write("key-only.pem", rootKey);

    const [notThere] = findingsFor(missing);

    // Each with the id npm run doctor --json names it by (#12821).
    expect(notThere.id).toBe("trusted-ca-file-missing");
    expect(notThere.level).toBe("stop");
    expect(notThere.message).toBe(
      `TRUSTED_CA_CERTIFICATES_FILE=${missing} in config.env names ${missing}, which does not exist: Docker Compose would not start OneUptime's containers.`,
    );
    expect(notThere.fix).toContain(
      `Put the PEM file of your certificate authorities at ${missing}`,
    );
    expect(notThere.fix).toContain(DOCS_URL);

    const [folder] = findingsFor(workDir);

    expect(folder.id).toBe("trusted-ca-file-not-a-file");
    expect(folder.level).toBe("stop");
    expect(folder.message).toContain("which is not a file.");

    const [noCertificate] = findingsFor(keyOnly);

    expect(noCertificate.id).toBe("trusted-ca-file-no-certificate");
    expect(noCertificate.level).toBe("stop");
    expect(noCertificate.message).toContain(
      "which holds no certificate in PEM form (-----BEGIN CERTIFICATE-----)",
    );
    expect(noCertificate.fix).toContain(
      "openssl x509 -inform der -in ca.crt -out ca.pem",
    );
  });

  test(`warns when a certificate authority expires within ${EXPIRY_WARN_DAYS} days, and when one has expired`, () => {
    const soon = write("soon-bundle.pem", `${rootPem}${soonPem}`);
    const findings = findingsFor(soon);

    expect(
      findings.map((finding) => {
        return finding.level;
      }),
    ).toEqual(["warn", "ok"]);
    // The server's id for the same, and the certificate it is about (#12821).
    expect([findings[0].id, findings[0].component]).toEqual([
      "trusted-ca-certificate-expiry",
      "CN=Example Soon CA",
    ]);
    expect(findings[0].message).toMatch(
      /^CN=Example Soon CA, a certificate authority in .+, expires on \d{4}-\d{2}-\d{2}, in 9 days: OneUptime then refuses the servers it signed\.$/,
    );
    expect(findings[0].fix).toBe(
      `Put its renewed certificate in ${soon} before then, and restart OneUptime: npm stop, then npm start.`,
    );

    // A year and a half on, the root has expired too; the proxy's has not.
    const later = findingsFor(soon, new Date(Date.now() + 550 * DAY));

    expect(
      later
        .filter((finding) => {
          return finding.level === "warn";
        })
        .map((finding) => {
          return finding.message.split(",")[0];
        }),
    ).toEqual(["O=Example Corp", "CN=Example Soon CA"]);
    expect(later[0].message).toContain(
      `expired on ${expiryDayOf(rootPem)}: OneUptime refuses the servers it signed.`,
    );
  });

  test("warns when the file holds a private key, and when not every user can read it", () => {
    const withKey = write("with-key.pem", `${rootPem}${rootKey}`);
    const ownerOnly = write("owner-only.pem", rootPem, 0o600);

    expect(findingsFor(withKey)[0]).toEqual({
      id: "trusted-ca-file-private-key",
      level: "warn",
      message: `${withKey} holds a private key besides certificates, and every OneUptime container TRUSTED_CA_CERTIFICATES_FILE reaches can read it.`,
      fix: `Keep only the certificate authorities' certificates in ${withKey}, and the key elsewhere. Then restart OneUptime: npm stop, then npm start.`,
    });

    const [unreadable, ok] = findingsFor(ownerOnly);

    expect(unreadable.id).toBe("trusted-ca-file-permissions");
    expect(unreadable.level).toBe("warn");
    expect(unreadable.message).toBe(
      `${ownerOnly} is not readable by every user of this server, and OneUptime's containers run as users of their own: the app, the global Runner and synthetic monitors' scripts would not trust its certificate authorities.`,
    );
    expect(unreadable.fix).toContain(`chmod 644 ${ownerOnly}`);
    expect(ok.level).toBe("ok");
  });

  test("counts a block marked as a certificate that is not one, and trusts the rest", () => {
    const broken = write(
      "broken.pem",
      `${rootPem}-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n`,
    );
    const [warning, ok] = findingsFor(broken);

    expect(warning.id).toBe("trusted-ca-file-invalid-certificates");
    expect(warning.message).toBe(
      `${broken} holds 1 block marked as a certificate that is not one: OneUptime trusts the 1 it can read.`,
    );
    expect(ok.message).toContain(
      "OneUptime trusts 1 certificate authority of your own",
    );
  });

  test("a file this user cannot read is a warning, never a reason to stop: Docker, which mounts it, may read it", () => {
    const fileSystem = {
      statSync: () => {
        return { isFile: () => true, mode: 0o100600 };
      },
      readFileSync: () => {
        throw Object.assign(new Error("permission denied"), { code: "EACCES" });
      },
    };

    expect(
      trustedCaFileFindings({
        settings: settingsWith("/root/ca.pem"),
        cwd: workDir,
        fileSystem: fileSystem,
      }),
    ).toEqual([
      {
        id: "trusted-ca-file-unreadable",
        level: "warn",
        message:
          "TRUSTED_CA_CERTIFICATES_FILE=/root/ca.pem in config.env names /root/ca.pem, which this user cannot read (EACCES), so it was not checked.",
        fix: "Make it readable by everyone (chmod 644 /root/ca.pem): certificate authorities' certificates are public.",
      },
    ]);
  });
});

describe("tlsSettingInConfigFindings: TLS settings config.env passes to no container", () => {
  test("NODE_TLS_REJECT_UNAUTHORIZED=0 has no effect there; the fix names TRUSTED_CA_CERTIFICATES_FILE", () => {
    const [finding] = tlsSettingInConfigFindings(
      new Map([["NODE_TLS_REJECT_UNAUTHORIZED", "0"]]),
    );

    // The id npm run doctor gave it before (#12821): the server's for TLS verification turned off.
    expect(finding.id).toBe("insecure-tls-bypass");
    expect(finding.level).toBe("warn");
    expect(finding.message).toMatch(
      /^NODE_TLS_REJECT_UNAUTHORIZED=0 in config\.env has no effect: Docker Compose passes it to no OneUptime container/,
    );
    expect(finding.fix).toContain(
      "name it in TRUSTED_CA_CERTIFICATES_FILE in config.env, then run npm start.",
    );
    expect(finding.fix).toContain(DOCS_URL);
    expect(finding.fix).not.toContain("NODE_EXTRA_CA_CERTS");
  });

  test("NODE_EXTRA_CA_CERTS has no effect there either: rename it TRUSTED_CA_CERTIFICATES_FILE", () => {
    const [finding] = tlsSettingInConfigFindings(
      new Map([["NODE_EXTRA_CA_CERTS", "/etc/ssl/corp-ca.pem"]]),
    );

    expect(finding.id).toBe("node-extra-ca-certs-in-config");
    expect(finding.message).toBe(
      "NODE_EXTRA_CA_CERTS=/etc/ssl/corp-ca.pem in config.env has no effect: Docker Compose passes it to no OneUptime container, and /etc/ssl/corp-ca.pem is a path on this server, which they do not have.",
    );
    expect(finding.fix).toMatch(
      /^Rename NODE_EXTRA_CA_CERTS to TRUSTED_CA_CERTIFICATES_FILE in config\.env, then run npm start/,
    );
  });

  test("says nothing of values that change nothing", () => {
    expect(
      tlsSettingInConfigFindings(
        new Map([
          ["NODE_TLS_REJECT_UNAUTHORIZED", "1"],
          ["NODE_EXTRA_CA_CERTS", ""],
        ]),
      ),
    ).toEqual([]);
  });

  test("npm start's check of names leaves NODE_EXTRA_CA_CERTS to these words, and knows TRUSTED_CA_CERTIFICATES_FILE", () => {
    const known = knownSettingNames(REPO_ROOT, new Map());

    expect(known.has(SETTING)).toBe(true);
    expect(
      settingNameFindings(
        new Map([
          ["NODE_EXTRA_CA_CERTS", "/etc/ssl/corp-ca.pem"],
          [SETTING, "./certs/ca-certificates.pem"],
        ]),
        known,
      ),
    ).toEqual([]);
  });
});

describe("docker-compose.base.yml", () => {
  test.each(SERVICES)(
    "%s mounts the file read-only, and points NODE_EXTRA_CA_CERTS at it only when one is named",
    (name) => {
      const service = readCompose("docker-compose.base.yml").services[name];

      expect(service.environment.NODE_EXTRA_CA_CERTS).toBe(
        `\${TRUSTED_CA_CERTIFICATES_FILE:+${CONTAINER_PATH}}`,
      );
      expect(service.volumes).toContainEqual({
        type: "bind",
        source: `\${TRUSTED_CA_CERTIFICATES_FILE:-${STAND_IN}}`,
        target: CONTAINER_PATH,
        read_only: true,
      });
    },
  );

  test("clickhouse mounts the file read-only, mounts trusted-ca.xml, and points CLICKHOUSE_EXTRA_CA_CERTS at it only when one is named", () => {
    const service = readCompose("docker-compose.base.yml").services.clickhouse;

    expect(service.environment.CLICKHOUSE_EXTRA_CA_CERTS).toBe(
      `\${TRUSTED_CA_CERTIFICATES_FILE:+${CONTAINER_PATH}}`,
    );
    expect(service.volumes).toContain(
      "./Clickhouse/config.d/trusted-ca.xml:/etc/clickhouse-server/config.d/trusted-ca.xml",
    );
    expect(service.volumes).toContainEqual({
      type: "bind",
      source: `\${TRUSTED_CA_CERTIFICATES_FILE:-${STAND_IN}}`,
      target: CONTAINER_PATH,
      read_only: true,
    });
  });

  test("the stand-in it mounts when none is named is in the checkout, and git keeps the files put beside it out", () => {
    const tracked = spawnSync("git", ["ls-files", "certs"], {
      cwd: REPO_ROOT,
      encoding: "utf8",
    }).stdout.split("\n");

    expect(tracked).toContain("certs/README.md");
    expect(
      spawnSync("git", ["check-ignore", "-q", "certs/ca-certificates.pem"], {
        cwd: REPO_ROOT,
      }).status,
    ).toBe(0);
    expect(
      spawnSync("git", ["check-ignore", "-q", "certs/README.md"], {
        cwd: REPO_ROOT,
      }).status,
    ).toBe(1);
    // It says what it is, to anyone who opens it in a container.
    expect(fs.readFileSync(path.join(REPO_ROOT, STAND_IN), "utf8")).toContain(
      `${SETTING}=./certs/ca-certificates.pem`,
    );
  });
});

const describeWithCompose = hasDockerCompose() ? describe : describe.skip;

describeWithCompose("what docker compose hands the containers", () => {
  test("with TRUSTED_CA_CERTIFICATES_FILE set: every OneUptime container, the scale overlay's included, has the file and NODE_EXTRA_CA_CERTS", () => {
    const services = renderCompose(
      ["docker-compose.yml", "docker-compose.scale.yml"],
      {
        TRUSTED_CA_CERTIFICATES_FILE: "./certs/ca-certificates.pem",
        COMPOSE_PROFILES: "worker,critical-worker,telemetry-writer",
      },
    ).services;

    for (const name of [
      "app",
      "worker",
      "critical-worker",
      "telemetry-writer",
      "ingress",
      "probe-1",
      "global-runner",
    ]) {
      const mount = services[name].volumes.find((volume) => {
        return volume.target === CONTAINER_PATH;
      });

      expect({
        name,
        env: services[name].environment.NODE_EXTRA_CA_CERTS,
      }).toEqual({ name, env: CONTAINER_PATH });
      expect(mount).toMatchObject({
        type: "bind",
        source: path.join(REPO_ROOT, "certs", "ca-certificates.pem"),
        read_only: true,
      });
    }

    // The data stores take none of it.
    expect(services.postgres.environment.NODE_EXTRA_CA_CERTS).toBeUndefined();
  });

  test("as config.example.env ships it: NODE_EXTRA_CA_CERTS empty, which Node.js ignores, and the stand-in mounted", () => {
    const services = renderCompose(["docker-compose.yml"]).services;

    for (const name of ["app", "ingress", "probe-1", "global-runner"]) {
      expect(services[name].environment.NODE_EXTRA_CA_CERTS).toBe("");
      expect(
        services[name].volumes.find((volume) => {
          return volume.target === CONTAINER_PATH;
        }).source,
      ).toBe(path.join(REPO_ROOT, "certs", "README.md"));
    }
  });

  test("a config.env from before the setting, without the line, starts as before", () => {
    const services = renderCompose(["docker-compose.yml"], {
      TRUSTED_CA_CERTIFICATES_FILE: undefined,
    }).services;

    expect(services.app.environment.NODE_EXTRA_CA_CERTS).toBe("");
  });
});

describe("the page the findings link to", () => {
  const section = () => {
    const page = fs.readFileSync(
      path.join(
        REPO_ROOT,
        "packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
      ),
      "utf8",
    );
    const start = page.indexOf("\n## Trust your own certificate authority\n");

    return start === -1
      ? ""
      : page.slice(start, page.indexOf("\n## ", start + 1));
  };

  test("has the section the link's anchor names", () => {
    expect(
      DOCS_URL.endsWith(
        "/installation/docker-compose#trust-your-own-certificate-authority",
      ),
    ).toBe(true);
    expect(section()).not.toBe("");
  });

  test("shows the setting, the restart a changed file needs, and how it goes with TWILIO_CA_BUNDLE", () => {
    expect(section()).toContain(`\n${SETTING}=./certs/ca-certificates.pem\n`);
    expect(section()).toContain("npm start");
    expect(section()).toContain("npm stop");
    expect(section()).toContain("TWILIO_CA_BUNDLE");
  });
});

describe("npm start", () => {
  const start = async (value) => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-trusted-ca-start-"),
    );
    const lines = [];
    const template = fs.readFileSync(
      path.join(REPO_ROOT, "config.example.env"),
      "utf8",
    );

    expect(template).toContain(`\n${SETTING}=\n`);
    fs.writeFileSync(path.join(directory, "config.example.env"), template);
    fs.writeFileSync(
      path.join(directory, "config.env"),
      template.replace(`\n${SETTING}=\n`, `\n${SETTING}=${value}\n`),
      { mode: 0o600 },
    );

    let code;

    try {
      code = await run({
        cwd: directory,
        env: { PATH: process.env.PATH },
        log: (message) => {
          lines.push.apply(lines, String(message).split("\n"));
        },
        runCommand: () => {
          return { status: 1, stdout: "", stderr: "no Docker here" };
        },
        isPortInUse: () => {
          return Promise.resolve(false);
        },
        lookupHost: () => {
          return Promise.resolve(null);
        },
        interfaces: {},
      });
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }

    return { code: code, lines: lines, directory: directory };
  };

  test("stops before Docker Compose mounts a file that is not there, naming the setting", async () => {
    const result = await start("./certs/ca-certificates.pem");

    expect(result.code).toBe(1);
    expect(result.lines).toContain(
      `  ✗ TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem in config.env names ${path.join(result.directory, "certs", "ca-certificates.pem")}, which does not exist: Docker Compose would not start OneUptime's containers. Put the PEM file of your certificate authorities at ${path.join(result.directory, "certs", "ca-certificates.pem")}, or set TRUSTED_CA_CERTIFICATES_FILE to where it is, or empty, in config.env. Then run npm start. See ${DOCS_URL}`,
    );
  });

  test("with a good file, says how many certificate authorities OneUptime trusts", async () => {
    const file = write("start.pem", rootPem);
    const result = await start(file);

    expect(
      result.lines.some((line) => {
        return line.startsWith(
          `  ✓ OneUptime trusts 1 certificate authority of your own, from ${file} (`,
        );
      }),
    ).toBe(true);
    expect(
      result.lines.some((line) => {
        return line.includes(SETTING) && line.startsWith("  ✗ ");
      }),
    ).toBe(false);
  });
});
