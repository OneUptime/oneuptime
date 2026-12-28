"use strict";

/**
 * Your own certificate for HOST on Docker Compose (#12971).
 *
 * SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE in config.env name a
 * certificate for HOST, followed by its chain, and its private key, in the
 * certs folder beside config.env, which docker-compose.base.yml mounts
 * read-only in the ingress. The ingress serves HOST over HTTPS with them,
 * with no second proxy in front. npm start checks them before Docker Compose
 * starts, with the ingress's own checks (packages/Nginx/HostCertificate.js),
 * and npm run doctor says the same (Scripts/Install/OwnCertificate.js).
 *
 * The certificates are made with openssl when the suite starts.
 */

const { execFileSync, spawnSync } = require("child_process");
const { X509Certificate } = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  DOCS_URL,
  ownCertificateFindings,
} = require("../../Scripts/Install/OwnCertificate");
const { run } = require("../../Scripts/Install/Preflight");
const {
  hasDockerCompose,
  readCompose,
  renderCompose,
} = require("./Utils/ComposePorts");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const HOST = "oneuptime.example.com";
const THEN = ` Then run npm start. See ${DOCS_URL}`;

const hasOpenssl = spawnSync("openssl", ["version"]).status === 0;
const describeWithOpenssl = hasOpenssl ? describe : describe.skip;
const isRoot = typeof process.getuid === "function" && process.getuid() === 0;

let workDir;

const openssl = (args) => {
  execFileSync("openssl", args, { cwd: workDir, stdio: "pipe" });
};

// A certificate for `names` and its key, in the work folder.
const makePair = (name, names, days) => {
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
    `${name}.crt`,
    "-days",
    String(days),
    "-subj",
    `/O=Example Corp/CN=${names[0]}`,
    "-addext",
    `subjectAltName=${names
      .map((entry) => {
        return `DNS:${entry}`;
      })
      .join(",")}`,
  ]);

  return {
    certificate: fs.readFileSync(path.join(workDir, `${name}.crt`), "utf8"),
    key: fs.readFileSync(path.join(workDir, `${name}.key`), "utf8"),
  };
};

let good;
let other;
let soon;

/*
 * A OneUptime folder with `files` in its certs folder ({ name: [text,
 * mode] }), and config.env's settings as a Map.
 */
const folderWith = (files) => {
  const directory = fs.mkdtempSync(path.join(workDir, "oneuptime-"));

  fs.mkdirSync(path.join(directory, "certs"));
  for (const [name, entry] of Object.entries(files || {})) {
    const file = path.join(directory, "certs", name);

    fs.writeFileSync(file, entry[0]);
    fs.chmodSync(file, entry[1] === undefined ? 0o600 : entry[1]);
  }

  return directory;
};

const settingsOf = (values) => {
  return new Map(
    Object.entries(
      Object.assign(
        {
          HOST: HOST,
          HTTP_PROTOCOL: "https",
          PROVISION_SSL: "false",
        },
        values,
      ),
    ),
  );
};

const findingsIn = (directory, values) => {
  return ownCertificateFindings({
    settings: settingsOf(values),
    cwd: directory,
  });
};

const idsOf = (findings) => {
  return findings.map((entry) => {
    return `${entry.level}:${entry.id}`;
  });
};

const PAIR = {
  SSL_CERTIFICATE_FILE: "./certs/oneuptime.crt",
  SSL_CERTIFICATE_KEY_FILE: "./certs/oneuptime.key",
};

beforeAll(() => {
  workDir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-own-cert-"));
  if (hasOpenssl) {
    good = makePair("good", [HOST], 365);
    other = makePair("other", [HOST], 365);
    soon = makePair("soon", [HOST], 7);
  }
});

afterAll(() => {
  fs.rmSync(workDir, { recursive: true, force: true });
});

describe("ownCertificateFindings: what npm start says of your own certificate", () => {
  test("says nothing when config.env names none", () => {
    const directory = folderWith({});

    expect(findingsIn(directory, {})).toEqual([]);
    expect(
      findingsIn(directory, {
        SSL_CERTIFICATE_FILE: " ",
        SSL_CERTIFICATE_KEY_FILE: "",
      }),
    ).toEqual([]);
  });

  test("one without the other stops it", () => {
    const directory = folderWith({});

    expect(
      findingsIn(directory, {
        SSL_CERTIFICATE_KEY_FILE: "./certs/oneuptime.key",
      }),
    ).toEqual([
      {
        id: "own-certificate-incomplete",
        level: "stop",
        message:
          "SSL_CERTIFICATE_KEY_FILE is set in config.env and SSL_CERTIFICATE_FILE is not: the ingress needs both the certificate and its private key.",
        fix: `Set both, each to a file in the certs folder (SSL_CERTIFICATE_FILE=./certs/oneuptime.crt, SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key), or empty both.${THEN}`,
      },
    ]);
  });

  test("an empty HOST stops it: there is no name to serve it for", () => {
    expect(
      idsOf(findingsIn(folderWith({}), Object.assign({ HOST: "" }, PAIR))),
    ).toEqual(["stop:own-certificate-no-host"]);
  });

  test("a path outside the certs folder, or one that starts with /, names nothing the ingress has", () => {
    const directory = folderWith({
      "oneuptime.crt": [good.certificate, 0o644],
    });
    const inside = path.join(directory, "certs", "oneuptime.crt");
    const findings = findingsIn(directory, {
      SSL_CERTIFICATE_FILE: inside,
      SSL_CERTIFICATE_KEY_FILE: "/etc/ssl/private/oneuptime.key",
    });

    expect(findings).toEqual([
      {
        id: "own-certificate-outside-certs-folder",
        level: "stop",
        message: `SSL_CERTIFICATE_FILE=${inside} in config.env names its file by a path that starts with /, which the ingress, where the certs folder has a path of its own, does not have.`,
        fix: `Set SSL_CERTIFICATE_FILE=./certs/oneuptime.crt in config.env.${THEN}`,
      },
      {
        id: "own-certificate-outside-certs-folder",
        level: "stop",
        message: `SSL_CERTIFICATE_KEY_FILE=/etc/ssl/private/oneuptime.key in config.env names a file outside the certs folder, ${path.join(directory, "certs")}, the only folder Docker Compose mounts in the ingress.`,
        fix: `Copy it into the certs folder (cp /etc/ssl/private/oneuptime.key ${path.join(directory, "certs")}/), and set SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key in config.env.${THEN}`,
      },
    ]);
  });

  test("a link out of the certs folder points at nothing in the ingress", () => {
    const directory = folderWith({ "oneuptime.key": [good.key] });
    const outside = path.join(directory, "elsewhere.crt");

    fs.writeFileSync(outside, good.certificate);
    fs.symlinkSync(outside, path.join(directory, "certs", "oneuptime.crt"));

    const findings = findingsIn(directory, PAIR);

    expect(idsOf(findings)).toEqual([
      "stop:own-certificate-outside-certs-folder",
    ]);
    expect(findings[0].message).toBe(
      `SSL_CERTIFICATE_FILE=./certs/oneuptime.crt in config.env is a link to ${outside}, outside the certs folder, which the ingress does not see.`,
    );
    expect(findings[0].fix).toContain("cp --remove-destination");
  });

  test("a file that is not there stops it, as the ingress would not serve it", () => {
    const directory = folderWith({ "oneuptime.key": [good.key] });

    expect(findingsIn(directory, PAIR)).toEqual([
      {
        id: "own-certificate-file-missing",
        level: "stop",
        message:
          "SSL_CERTIFICATE_FILE names ./certs/oneuptime.crt, which does not exist.",
        fix: `Put HOST's certificate, followed by its chain, and its private key in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name, each in PEM form.${THEN}`,
      },
    ]);
  });

  test("PROVISION_SSL=true beside it stops it: Let's Encrypt would be asked for another", () => {
    const directory = folderWith({
      "oneuptime.crt": [good.certificate, 0o644],
      "oneuptime.key": [good.key],
    });
    const findings = findingsIn(
      directory,
      Object.assign({ PROVISION_SSL: "true" }, PAIR),
    );

    expect(findings[0]).toEqual({
      id: "own-certificate-with-provision-ssl",
      level: "stop",
      message:
        "SSL_CERTIFICATE_FILE serves HOST with your own certificate, and PROVISION_SSL=true would have OneUptime order another for it from Let's Encrypt: config.env sets both.",
      fix: `Set PROVISION_SSL=false in config.env to serve your own, or empty SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE to have Let's Encrypt's. Free certificates for custom domains need neither: CUSTOM_DOMAIN_CERTIFICATES=letsencrypt turns them on.${THEN}`,
    });
  });

  describeWithOpenssl("with certificates", () => {
    test("a pair the ingress can serve: which certificate HOST is served with, and until when", () => {
      const directory = folderWith({
        "oneuptime.crt": [good.certificate, 0o644],
        "oneuptime.key": [good.key],
      });
      const expires = new Date(new X509Certificate(good.certificate).validTo)
        .toISOString()
        .slice(0, 10);

      expect(findingsIn(directory, PAIR)).toEqual([
        {
          id: "own-certificate-valid",
          level: "ok",
          message: `HOST (${HOST}) is served with the certificate in ./certs/oneuptime.crt, issued by Example Corp for ${HOST}; it expires on ${expires}.`,
          fix: null,
        },
      ]);
    });

    test("a key that is not the certificate's stops it, before Docker Compose starts", () => {
      const directory = folderWith({
        "oneuptime.crt": [good.certificate, 0o644],
        "oneuptime.key": [other.key],
      });

      expect(findingsIn(directory, PAIR)).toEqual([
        {
          id: "own-certificate-key-mismatch",
          level: "stop",
          message:
            "The private key in ./certs/oneuptime.key is not the key of the certificate in ./certs/oneuptime.crt, so nginx cannot serve them.",
          fix: `Put the key the certificate was issued with in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name: for a pair, openssl x509 -noout -pubkey -in cert.pem and openssl pkey -pubout -in key.pem print the same public key.${THEN}`,
        },
      ]);
    });

    test("a certificate for another HOST stops it", () => {
      const directory = folderWith({
        "oneuptime.crt": [good.certificate, 0o644],
        "oneuptime.key": [good.key],
      });

      expect(
        idsOf(
          findingsIn(
            directory,
            Object.assign({ HOST: "status.example.org:443" }, PAIR),
          ),
        ),
      ).toEqual(["stop:own-certificate-wrong-name"]);
    });

    test("one that expires within 14 days, a key every user can read and HTTP_PROTOCOL http are warnings", () => {
      const directory = folderWith({
        "oneuptime.crt": [soon.certificate, 0o644],
        "oneuptime.key": [soon.key, 0o644],
      });
      const findings = findingsIn(
        directory,
        Object.assign({ HTTP_PROTOCOL: "http" }, PAIR),
      );

      expect(idsOf(findings)).toEqual([
        "warn:own-certificate-expiring",
        "ok:own-certificate-valid",
        "warn:own-certificate-key-permissions",
        "warn:own-certificate-http-protocol",
      ]);
      expect(findings[2].fix).toBe(
        `Keep it to its owner: chmod 600 ${path.join(directory, "certs", "oneuptime.key")}. The ingress reads it as root.`,
      );
      expect(findings[3].message).toBe(
        "SSL_CERTIFICATE_FILE serves HOST over HTTPS, but HTTP_PROTOCOL in config.env is http: OneUptime builds http:// links, and keeps sign-in cookies off HTTPS.",
      );
    });

    (isRoot ? test.skip : test)(
      "a file this user cannot read is a warning, never a reason to stop: Docker reads it as root",
      () => {
        const directory = folderWith({
          "oneuptime.crt": [good.certificate, 0o644],
          "oneuptime.key": [good.key, 0o000],
        });
        const findings = findingsIn(directory, PAIR);

        expect(idsOf(findings)).toEqual([
          "warn:own-certificate-file-unreadable",
        ]);
        expect(findings[0].message).toBe(
          "SSL_CERTIFICATE_KEY_FILE names ./certs/oneuptime.key, which cannot be read (EACCES). This user cannot check it, so npm start did not.",
        );
      },
    );
  });
});

describeWithOpenssl("npm start", () => {
  const start = async (files, values) => {
    const directory = folderWith(files);
    const lines = [];
    let config = fs.readFileSync(
      path.join(REPO_ROOT, "config.example.env"),
      "utf8",
    );

    fs.writeFileSync(path.join(directory, "config.example.env"), config);
    for (const [name, value] of Object.entries(values)) {
      expect(config).toMatch(new RegExp(`\\n${name}=[^\\n]*\\n`));
      config = config.replace(
        new RegExp(`\\n${name}=[^\\n]*\\n`),
        `\n${name}=${value}\n`,
      );
    }
    fs.writeFileSync(path.join(directory, "config.env"), config, {
      mode: 0o600,
    });

    const code = await run({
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

    return { code: code, lines: lines, directory: directory };
  };

  const SETTINGS = Object.assign(
    { HOST: HOST, HTTP_PROTOCOL: "https", PROVISION_SSL: "false" },
    PAIR,
  );

  test("stops before Docker Compose starts when the key is not the certificate's, saying how to tell", async () => {
    const result = await start(
      {
        "oneuptime.crt": [good.certificate, 0o644],
        "oneuptime.key": [other.key],
      },
      SETTINGS,
    );

    expect(result.code).toBe(1);
    expect(result.lines).toContain(
      `  ✗ The private key in ./certs/oneuptime.key is not the key of the certificate in ./certs/oneuptime.crt, so nginx cannot serve them. Put the key the certificate was issued with in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name: for a pair, openssl x509 -noout -pubkey -in cert.pem and openssl pkey -pubout -in key.pem print the same public key.${THEN}`,
    );
  });

  test("with a pair it can serve, says which certificate HOST is served with", async () => {
    const result = await start(
      {
        "oneuptime.crt": [good.certificate, 0o644],
        "oneuptime.key": [good.key],
      },
      SETTINGS,
    );

    expect(
      result.lines.some((line) => {
        return line.startsWith(
          `  ✓ HOST (${HOST}) is served with the certificate in ./certs/oneuptime.crt, issued by Example Corp`,
        );
      }),
    ).toBe(true);
    expect(
      result.lines.some((line) => {
        return line.startsWith("  ✗ ") && line.includes("SSL_CERTIFICATE");
      }),
    ).toBe(false);
  });
});

describe("what docker compose hands the ingress", () => {
  test("docker-compose.base.yml mounts the certs folder, read-only, in the ingress alone, and passes both settings", () => {
    const compose = readCompose("docker-compose.base.yml");
    const ingress = compose.services.ingress;

    expect(ingress.volumes).toContainEqual({
      type: "bind",
      source: "./certs",
      target: "/etc/oneuptime/certs",
      read_only: true,
    });
    expect(ingress.environment.SSL_CERTIFICATE_FILE).toBe(
      "${SSL_CERTIFICATE_FILE:-}",
    );
    expect(ingress.environment.SSL_CERTIFICATE_KEY_FILE).toBe(
      "${SSL_CERTIFICATE_KEY_FILE:-}",
    );
    // The app is told the certificate is yours, so it orders none for HOST; never the key.
    expect(compose.services.app.environment.SSL_CERTIFICATE_FILE).toBe(
      "${SSL_CERTIFICATE_FILE:-}",
    );
    expect(compose.services.app.environment.SSL_CERTIFICATE_KEY_FILE).toBe(
      undefined,
    );
    for (const [name, service] of Object.entries(compose.services)) {
      if (name === "ingress") {
        continue;
      }
      expect(
        (service.volumes || []).filter((volume) => {
          return typeof volume === "object" && volume.source === "./certs";
        }),
      ).toEqual([]);
    }
  });

  (hasDockerCompose() ? test : test.skip)(
    "docker compose renders the mount and the settings",
    () => {
      const services = renderCompose(["docker-compose.yml"], PAIR).services;
      const ingress = services.ingress;

      expect(ingress.environment.SSL_CERTIFICATE_FILE).toBe(
        "./certs/oneuptime.crt",
      );
      expect(ingress.environment.SSL_CERTIFICATE_KEY_FILE).toBe(
        "./certs/oneuptime.key",
      );
      expect(
        ingress.volumes.some((volume) => {
          return (
            volume.target === "/etc/oneuptime/certs" &&
            volume.read_only === true &&
            volume.source === path.join(REPO_ROOT, "certs")
          );
        }),
      ).toBe(true);
    },
  );
});
