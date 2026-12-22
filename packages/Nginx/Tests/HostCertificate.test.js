/**
 * Your own certificate for HOST (#12971): HostCertificate.js.
 *
 * SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name a certificate you
 * already have for HOST, followed by its chain, and its private key. The
 * ingress serves HOST over HTTPS with them where PROVISION_SSL serves the
 * certificate Let's Encrypt issues, and serves only a pair that passes the
 * checks an uploaded certificate of a custom domain passes. Before, serving
 * a certificate of your own took a second TLS-terminating proxy in front.
 *
 * Here: the checks, against certificates openssl makes; where the ingress
 * reads the files from on Docker Compose and on Kubernetes; the copy into
 * ServerCerts it serves HOST from; its command line; where run.sh copies
 * the pair, with the ingress's own port of this file (oneuptime-ingress
 * host-certificate, rust/crates/ou-ingress); and the HTTPS server
 * envsubst-on-templates.sh renders for it. The installer
 * (Scripts/Install/OwnCertificate.js) checks a pair with this file on the
 * host.
 */

const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { after, before, describe, test } = require("node:test");

const { NGINX_DIRECTORY, readTemplate } = require("./NginxConfigParser");
const { hasOpenssl, makeTestCertificates } = require("./TestCertificates");
const { scriptPath } = require("./StubNginx");

const HostCertificate = require("../HostCertificate");

const SCRIPT_PATH = path.join(NGINX_DIRECTORY, "HostCertificate.js");
const ENVSUBST_PATH = path.join(NGINX_DIRECTORY, "envsubst-on-templates.sh");
const RUN_PATH = path.join(NGINX_DIRECTORY, "run.sh");
const HOST = "oneuptime.acme.com";
const DAY = 24 * 60 * 60 * 1000;

const opensslSkip = hasOpenssl ? false : "openssl not on PATH";

let made;

before(() => {
  if (hasOpenssl) {
    made = makeTestCertificates();
  }
});

after(() => {
  if (made) {
    made.cleanUp();
  }
});

// The findings of a pair of files, as the ingress reads them, by id and level.
function findingsOf(pair, options = {}) {
  return HostCertificate.findingsOfPair({
    certificatePem:
      options.certificatePem === undefined
        ? made.read(pair.certificate)
        : options.certificatePem,
    keyPem: options.keyPem === undefined ? made.read(pair.key) : options.keyPem,
    hostname: options.hostname || HOST,
    now: options.now || new Date(),
    files: { certificate: "cert.pem", key: "key.pem" },
  });
}

function idsOf(findings) {
  return findings.map((entry) => {
    return `${entry.level}:${entry.id}`;
  });
}

function validToOf(file) {
  return new Date(new crypto.X509Certificate(made.read(file)).validTo);
}

describe("the settings", () => {
  test("neither set is none; each is trimmed", () => {
    assert.equal(HostCertificate.settingsOf({}), null);
    assert.equal(
      HostCertificate.settingsOf({
        SSL_CERTIFICATE_FILE: "  ",
        SSL_CERTIFICATE_KEY_FILE: "",
      }),
      null,
    );
    assert.deepEqual(
      HostCertificate.settingsOf({
        SSL_CERTIFICATE_FILE: " ./certs/a.crt ",
        SSL_CERTIFICATE_KEY_FILE: "./certs/a.key\n",
      }),
      { certificateFile: "./certs/a.crt", keyFile: "./certs/a.key" },
    );
  });

  test("HOST's name is HOST without its port, in lower case, as run.sh names its files", () => {
    assert.equal(HostCertificate.hostnameOf("OneUptime.Acme.com:8443"), HOST);
    assert.equal(
      HostCertificate.hostnameOf("203.0.113.10:8080"),
      "203.0.113.10",
    );
    assert.equal(
      HostCertificate.hostnameOf("[2001:DB8::1]:8443"),
      "[2001:db8::1]",
    );
    assert.equal(HostCertificate.hostnameOf("2001:db8::1"), "2001:db8::1");
    assert.equal(HostCertificate.hostnameOf(""), "");
    assert.equal(HostCertificate.hostnameOf(undefined), "");
  });

  test("a path that does not start with / is read from the folder config.env is in, as Docker Compose mounts it", () => {
    assert.equal(
      HostCertificate.pathInIngress("./certs/oneuptime.crt"),
      "/etc/oneuptime/certs/oneuptime.crt",
    );
    assert.equal(
      HostCertificate.pathInIngress("certs/oneuptime.crt"),
      "/etc/oneuptime/certs/oneuptime.crt",
    );
    assert.equal(
      HostCertificate.pathInIngress("/etc/oneuptime/host-certificate/tls.crt"),
      "/etc/oneuptime/host-certificate/tls.crt",
    );
  });

  test("a fix names the Secret on Kubernetes, and the files on Docker Compose", () => {
    const secret = HostCertificate.whereOf({
      SSL_CERTIFICATE_FILE: "/etc/oneuptime/host-certificate/tls.crt",
      SSL_CERTIFICATE_KEY_FILE: "/etc/oneuptime/host-certificate/tls.key",
    });
    const files = HostCertificate.whereOf({
      SSL_CERTIFICATE_FILE: "./certs/oneuptime.crt",
      SSL_CERTIFICATE_KEY_FILE: "./certs/oneuptime.key",
    });

    assert.match(
      HostCertificate.fixOf("own-certificate-key-mismatch", secret),
      /in the Secret ssl\.certificate\.existingSecret names \(kubectl create secret tls <name> --cert=cert\.pem --key=key\.pem --dry-run=client -o yaml \| kubectl apply -f -\)/,
    );
    assert.match(
      HostCertificate.fixOf("own-certificate-key-mismatch", files),
      /in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name:/,
    );
  });

  test("a line of --check has four fields and no line break, whatever a message holds", () => {
    assert.equal(
      HostCertificate.checkLine(
        {
          id: "own-certificate-expired",
          level: "stop",
          message: "The certificate | in a\nfile expired.",
        },
        { files: "the files" },
      ),
      "stop|own-certificate-expired|The certificate in a file expired.|Put the renewed certificate and its key in the files: the ingress serves them within a minute or two, with no restart.",
    );
    assert.equal(
      HostCertificate.checkLine(
        { id: "own-certificate-valid", level: "ok", message: "Fine." },
        { files: "the files" },
      ),
      "ok|own-certificate-valid|Fine.|",
    );
  });
});

describe("what the files hold", { skip: opensslSkip }, () => {
  test("a pair that passes: which certificate HOST is served with, by whom, for which names, until when", () => {
    const findings = findingsOf(made.good);

    assert.deepEqual(findings, [
      {
        id: "own-certificate-valid",
        level: "ok",
        message: `HOST (${HOST}) is served with the certificate in cert.pem, issued by Acme Corp for ${HOST}; it expires on ${validToOf(made.good.certificate).toISOString().slice(0, 10)}.`,
      },
    ]);
  });

  test("a certificate followed by the root that issued it passes", () => {
    assert.deepEqual(idsOf(findingsOf(made.chained)), [
      "ok:own-certificate-valid",
    ]);
  });

  test("the chain before the certificate stops it: nginx serves the first", () => {
    assert.deepEqual(idsOf(findingsOf(made.reversed)), [
      "stop:own-certificate-wrong-name",
      "stop:own-certificate-not-first",
    ]);
  });

  test("a key that is not the certificate's stops it", () => {
    assert.deepEqual(
      findingsOf({ certificate: made.good.certificate, key: made.other.key }),
      [
        {
          id: "own-certificate-key-mismatch",
          level: "stop",
          message:
            "The private key in key.pem is not the key of the certificate in cert.pem, so nginx cannot serve them.",
        },
      ],
    );
  });

  test("a certificate for another name stops it, saying which names it has", () => {
    assert.deepEqual(findingsOf(made.elsewhere), [
      {
        id: "own-certificate-wrong-name",
        level: "stop",
        message: `The certificate in cert.pem is for status.example.org, which does not cover ${HOST}, HOST's name, so browsers refuse it.`,
      },
    ]);
  });

  test("a wildcard covers one level below it, as browsers read it", () => {
    assert.deepEqual(idsOf(findingsOf(made.wildcard)), [
      "ok:own-certificate-valid",
    ]);
    assert.deepEqual(
      idsOf(findingsOf(made.wildcard, { hostname: "acme.com" })),
      ["stop:own-certificate-wrong-name"],
    );
    assert.deepEqual(
      idsOf(findingsOf(made.wildcard, { hostname: "a.oneuptime.acme.com" })),
      ["stop:own-certificate-wrong-name"],
    );
  });

  test("an IP address is covered by an IP address name alone", () => {
    assert.deepEqual(
      idsOf(findingsOf(made.address, { hostname: "203.0.113.10" })),
      ["ok:own-certificate-valid"],
    );
    assert.deepEqual(
      idsOf(findingsOf(made.good, { hostname: "203.0.113.10" })),
      ["stop:own-certificate-wrong-name"],
    );
  });

  test("an expired certificate stops it, and so does one not valid yet", () => {
    const validTo = validToOf(made.good.certificate);

    assert.deepEqual(
      idsOf(findingsOf(made.good, { now: new Date(validTo.getTime() + DAY) })),
      ["stop:own-certificate-expired"],
    );
    assert.deepEqual(
      idsOf(findingsOf(made.good, { now: new Date(Date.now() - 2 * DAY) })),
      ["stop:own-certificate-not-yet-valid"],
    );
  });

  test("one that expires within 14 days is served, with a warning", () => {
    const findings = findingsOf(made.soon);

    assert.deepEqual(idsOf(findings), [
      "warn:own-certificate-expiring",
      "ok:own-certificate-valid",
    ]);
    assert.match(
      findings[0].message,
      /^The certificate in cert\.pem expires on \d{4}-\d{2}-\d{2}, in [67] days\.$/,
    );
    assert.equal(HostCertificate.EXPIRY_WARN_DAYS, 14);
  });

  test("a key with a passphrase stops it: nginx cannot type one", () => {
    assert.deepEqual(idsOf(findingsOf(made.encrypted)), [
      "stop:own-certificate-key-passphrase",
    ]);
    assert.deepEqual(
      idsOf(
        findingsOf(made.good, {
          keyPem:
            "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n-----END RSA PRIVATE KEY-----\n",
        }),
      ),
      ["stop:own-certificate-key-passphrase"],
    );
  });

  test("no certificate or no key in PEM form stops it, and so does one that cannot be read", () => {
    assert.deepEqual(
      idsOf(findingsOf(made.good, { certificatePem: "MIIB binary" })),
      ["stop:own-certificate-no-certificate"],
    );
    assert.deepEqual(
      idsOf(
        findingsOf(made.good, {
          certificatePem:
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
        }),
      ),
      ["stop:own-certificate-unreadable"],
    );
    assert.deepEqual(idsOf(findingsOf(made.good, { keyPem: "" })), [
      "stop:own-certificate-no-key",
    ]);
    assert.deepEqual(
      idsOf(
        findingsOf(made.good, {
          keyPem:
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
        }),
      ),
      ["stop:own-certificate-key-unreadable"],
    );
  });
});

describe("the files, as the ingress reads them", { skip: opensslSkip }, () => {
  const envOf = (pair, host) => {
    return {
      SSL_CERTIFICATE_FILE: pair.certificate,
      SSL_CERTIFICATE_KEY_FILE: pair.key,
      HOST: host === undefined ? `${HOST}:443` : host,
    };
  };

  test("with neither setting there is nothing to read", () => {
    assert.equal(HostCertificate.readInIngress({ env: { HOST } }), null);
  });

  test("a pair that passes is read, with when it expires", () => {
    const read = HostCertificate.readInIngress({ env: envOf(made.good) });

    assert.equal(read.hostname, HOST);
    assert.equal(read.certificateFile, made.good.certificate);
    assert.equal(read.certificatePem, made.read(made.good.certificate));
    assert.equal(read.keyPem, made.read(made.good.key));
    assert.deepEqual(read.expiresAt, validToOf(made.good.certificate));
    assert.deepEqual(idsOf(read.findings), ["ok:own-certificate-valid"]);
    assert.ok(
      read.findings[0].message.includes(
        `the certificate in ${made.good.certificate}, issued by`,
      ),
      read.findings[0].message,
    );
  });

  test("a pair that does not pass is not handed on", () => {
    const read = HostCertificate.readInIngress({
      env: envOf({ certificate: made.good.certificate, key: made.other.key }),
    });

    assert.equal(read.certificatePem, null);
    assert.equal(read.keyPem, null);
    assert.deepEqual(idsOf(read.findings), [
      "stop:own-certificate-key-mismatch",
    ]);
  });

  test("one setting without the other, or no HOST, stops it", () => {
    assert.deepEqual(
      idsOf(
        HostCertificate.readInIngress({
          env: { SSL_CERTIFICATE_FILE: made.good.certificate, HOST },
        }).findings,
      ),
      ["stop:own-certificate-incomplete"],
    );
    assert.deepEqual(
      idsOf(
        HostCertificate.readInIngress({ env: envOf(made.good, "") }).findings,
      ),
      ["stop:own-certificate-no-host"],
    );
  });

  test("a relative path outside the certs folder names nothing the ingress has", () => {
    const read = HostCertificate.readInIngress({
      env: {
        SSL_CERTIFICATE_FILE: "./oneuptime.crt",
        SSL_CERTIFICATE_KEY_FILE: "./certs/../config.env",
        HOST,
      },
    });

    assert.deepEqual(idsOf(read.findings), [
      "stop:own-certificate-outside-certs-folder",
      "stop:own-certificate-outside-certs-folder",
    ]);
    assert.equal(read.certificateFile, "/etc/oneuptime/oneuptime.crt");
  });

  test("a file that is not there, a folder and a file too large are each said", () => {
    const large = made.path("large.crt");

    fs.writeFileSync(
      large,
      Buffer.alloc(HostCertificate.MAXIMUM_FILE_BYTES + 1, 65),
    );

    assert.deepEqual(
      HostCertificate.readInIngress({
        env: envOf({
          certificate: made.path("missing.crt"),
          key: made.good.key,
        }),
      }).findings,
      [
        {
          id: "own-certificate-file-missing",
          level: "stop",
          message: `SSL_CERTIFICATE_FILE names ${made.path("missing.crt")}, which does not exist.`,
        },
      ],
    );
    assert.deepEqual(
      idsOf(
        HostCertificate.readInIngress({
          env: envOf({ certificate: made.directory, key: large }),
        }).findings,
      ),
      [
        "stop:own-certificate-not-a-file",
        "stop:own-certificate-file-too-large",
      ],
    );
  });
});

describe("the copy nginx serves HOST from", { skip: opensslSkip }, () => {
  test("a pair that passes is copied into ServerCerts as HOST's name, the key readable by its owner alone, and again only when it changes", () => {
    const certificates = fs.mkdtempSync(path.join(os.tmpdir(), "nginx-certs-"));
    const pair = {
      certificate: made.path("served.crt"),
      key: made.path("served.key"),
    };
    const env = {
      SSL_CERTIFICATE_FILE: pair.certificate,
      SSL_CERTIFICATE_KEY_FILE: pair.key,
      HOST: "OneUptime.Acme.com",
    };
    const served = (extension) => {
      return path.join(certificates, "ServerCerts", `${HOST}.${extension}`);
    };

    try {
      fs.copyFileSync(made.good.certificate, pair.certificate);
      fs.copyFileSync(made.good.key, pair.key);

      const first = HostCertificate.install({
        env,
        certificatesDirectory: certificates,
      });

      assert.equal(first.installed, true);
      assert.equal(first.changed, true);
      assert.equal(
        fs.readFileSync(served("crt"), "utf8"),
        made.read(made.good.certificate),
      );
      assert.equal(
        fs.readFileSync(served("key"), "utf8"),
        made.read(made.good.key),
      );
      assert.equal(fs.statSync(served("key")).mode & 0o777, 0o600);
      assert.equal(fs.statSync(served("crt")).mode & 0o777, 0o644);

      const again = HostCertificate.install({
        env,
        certificatesDirectory: certificates,
      });

      assert.equal(again.installed, true);
      assert.equal(again.changed, false);

      // Renewed: a new certificate and key over the old files.
      fs.copyFileSync(made.other.certificate, pair.certificate);
      fs.copyFileSync(made.other.key, pair.key);

      assert.equal(
        HostCertificate.install({ env, certificatesDirectory: certificates })
          .changed,
        true,
      );
      assert.equal(
        fs.readFileSync(served("key"), "utf8"),
        made.read(made.other.key),
      );

      // A renewed certificate with the old key: not copied, so nginx keeps the pair it has.
      fs.copyFileSync(made.good.certificate, pair.certificate);

      const refused = HostCertificate.install({
        env,
        certificatesDirectory: certificates,
      });

      assert.equal(refused.installed, false);
      assert.deepEqual(idsOf(refused.read.findings), [
        "stop:own-certificate-key-mismatch",
      ]);
      assert.equal(
        fs.readFileSync(served("crt"), "utf8"),
        made.read(made.other.certificate),
      );
      assert.equal(
        fs.readFileSync(served("key"), "utf8"),
        made.read(made.other.key),
      );
      // No temporary file is left beside them.
      assert.deepEqual(
        fs.readdirSync(path.join(certificates, "ServerCerts")).sort(),
        [`${HOST}.crt`, `${HOST}.key`],
      );
    } finally {
      fs.rmSync(certificates, { recursive: true, force: true });
    }
  });
});

describe("the command line", { skip: opensslSkip }, () => {
  const run = (args, env) => {
    return spawnSync(process.execPath, [SCRIPT_PATH].concat(args), {
      encoding: "utf8",
      env: Object.assign({ PATH: process.env.PATH }, env),
    });
  };

  test("--check without the settings says there is nothing of yours to serve", () => {
    const result = run(["--check"], { HOST });

    assert.equal(result.status, 0);
    assert.equal(
      result.stdout,
      "none|own-certificate-not-set|SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE are not set: HOST is served with no certificate of your own.|\n",
    );
  });

  test("--check prints a line for each finding, with its fix, and never what the files hold", () => {
    const result = run(["--check"], {
      HOST,
      SSL_CERTIFICATE_FILE: made.soon.certificate,
      SSL_CERTIFICATE_KEY_FILE: made.other.key,
    });

    assert.equal(result.status, 0);
    assert.deepEqual(result.stdout.split("\n").filter(Boolean), [
      `stop|own-certificate-key-mismatch|The private key in ${made.other.key} is not the key of the certificate in ${made.soon.certificate}, so nginx cannot serve them.|Put the key the certificate was issued with in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name: for a pair, openssl x509 -noout -pubkey -in cert.pem and openssl pkey -pubout -in key.pem print the same public key.`,
    ]);
    assert.ok(!result.stdout.includes("PRIVATE KEY-----"));
  });

  test("--install copies a pair that passes and says which certificate HOST is served with; one that does not, it says why and exits 0 all the same", () => {
    const certificates = fs.mkdtempSync(path.join(os.tmpdir(), "nginx-certs-"));

    try {
      const installed = run(["--install", certificates], {
        HOST,
        SSL_CERTIFICATE_FILE: made.good.certificate,
        SSL_CERTIFICATE_KEY_FILE: made.good.key,
      });

      assert.equal(installed.status, 0, installed.stderr);
      assert.ok(
        installed.stdout.startsWith(
          `[ingress] HOST (${HOST}) is served with the certificate in `,
        ),
        installed.stdout,
      );
      assert.ok(
        fs.existsSync(path.join(certificates, "ServerCerts", `${HOST}.crt`)),
      );

      const refused = run(["--install", certificates], {
        HOST,
        SSL_CERTIFICATE_FILE: made.elsewhere.certificate,
        SSL_CERTIFICATE_KEY_FILE: made.elsewhere.key,
      });

      assert.equal(refused.status, 0);
      assert.match(
        refused.stderr,
        /^\[ingress\] Not serving your own certificate for HOST: The certificate in .* is for status\.example\.org, which does not cover oneuptime\.acme\.com, HOST's name, so browsers refuse it\. Put a certificate whose names cover HOST in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name/,
      );
      // The pair it had is kept.
      assert.equal(
        fs.readFileSync(
          path.join(certificates, "ServerCerts", `${HOST}.crt`),
          "utf8",
        ),
        made.read(made.good.certificate),
      );
    } finally {
      fs.rmSync(certificates, { recursive: true, force: true });
    }
  });

  test("anything else is a usage error", () => {
    const result = run([], {});

    assert.equal(result.status, 2);
    assert.match(
      result.stderr,
      /^Usage: node HostCertificate\.js --check \| --install/,
    );
  });
});

/*
 * envsubst-on-templates.sh renders HOST's HTTPS server on 7850 with
 * SSL_CERTIFICATE_FILE as it does with PROVISION_SSL. It writes the
 * temporary certificate where the ingress image keeps its certificates, so
 * this runs a copy of it that keeps them in a folder of the test's own.
 */
const envsubstSkip = (() => {
  if (!hasOpenssl) {
    return opensslSkip;
  }

  const probe = spawnSync("envsubst", ["--version"], { encoding: "utf8" });

  return !probe.error && probe.status === 0 ? false : "envsubst not on PATH";
})();

describe("the HTTPS server nginx gets for HOST", { skip: envsubstSkip }, () => {
  const render = (environment, prepare) => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "own-certificate-render-"),
    );
    const serverCerts = path.join(directory, "ServerCerts");
    const templates = path.join(directory, "templates");
    const output = path.join(directory, "out");
    const script = path.join(directory, "envsubst-on-templates.sh");
    const original = fs.readFileSync(ENVSUBST_PATH, "utf8");

    assert.ok(
      original.includes('SERVER_CERT_DIRECTORY="/etc/nginx/certs/ServerCerts"'),
    );
    fs.writeFileSync(
      script,
      original.replace(
        'SERVER_CERT_DIRECTORY="/etc/nginx/certs/ServerCerts"',
        `SERVER_CERT_DIRECTORY="${serverCerts}"`,
      ),
      { mode: 0o755 },
    );
    fs.mkdirSync(templates);
    fs.mkdirSync(output);
    fs.writeFileSync(
      path.join(templates, "default.conf.template"),
      readTemplate(),
    );

    try {
      if (prepare) {
        prepare(serverCerts);
      }

      const result = spawnSync("sh", [script], {
        encoding: "utf8",
        env: {
          PATH: scriptPath(),
          NGINX_ENVSUBST_TEMPLATE_DIR: templates,
          NGINX_ENVSUBST_OUTPUT_DIR: output,
          NGINX_IPV6_SUPPORT_FILE: path.join(directory, "no-ipv6"),
          ...environment,
        },
      });

      assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);

      return {
        stdout: result.stdout,
        rendered: fs.readFileSync(path.join(output, "default.conf"), "utf8"),
        certificate: path.join(serverCerts, `${HOST}.crt`),
        read: (file) => {
          return fs.readFileSync(file, "utf8");
        },
      };
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  };

  test("with your own certificate copied, HOST is served over HTTPS with it, and no temporary one is made", () => {
    let copied = null;
    const result = render(
      {
        PRIMARY_DOMAIN: HOST,
        SSL_CERTIFICATE_FILE: "./certs/oneuptime.crt",
      },
      (serverCerts) => {
        fs.mkdirSync(serverCerts, { recursive: true });
        fs.copyFileSync(
          made.good.certificate,
          path.join(serverCerts, `${HOST}.crt`),
        );
        fs.copyFileSync(made.good.key, path.join(serverCerts, `${HOST}.key`));
        copied = made.read(made.good.certificate);
      },
    );

    assert.match(result.rendered, /listen 7850 ssl;/);
    assert.ok(
      result.rendered.split("\n").some((line) => {
        const directive = line.trim();

        return (
          directive.startsWith("ssl_certificate ") &&
          directive.endsWith(`/ServerCerts/${HOST}.crt;`)
        );
      }),
      result.rendered,
    );
    assert.ok(
      !result.stdout.includes("Generating temporary self-signed certificate"),
    );
    assert.ok(copied);
  });

  test("until it can be served, a temporary certificate stands in, and the log says where to look", () => {
    const result = render({
      PRIMARY_DOMAIN: HOST,
      SSL_CERTIFICATE_FILE: "./certs/oneuptime.crt",
    });

    assert.match(result.rendered, /listen 7850 ssl;/);
    assert.match(
      result.stdout,
      /Generating temporary self-signed certificate for 'oneuptime\.acme\.com' until your own certificate \(SSL_CERTIFICATE_FILE\) can be served: the ingress's log says why it cannot\./,
    );
  });

  test("without it or PROVISION_SSL, HOST has no HTTPS server, as before", () => {
    const result = render({ PRIMARY_DOMAIN: HOST, SSL_CERTIFICATE_FILE: "  " });

    assert.doesNotMatch(result.rendered, /listen 7850 ssl;/);
  });
});

test("run.sh copies your own certificate before nginx's configuration is rendered, and starts nginx whatever it holds", () => {
  const script = fs.readFileSync(RUN_PATH, "utf8");
  const install = script.indexOf(
    "oneuptime-ingress host-certificate --install /etc/nginx/certs || true",
  );
  const render = script.indexOf("\n/etc/nginx/envsubst-on-templates.sh\n");

  assert.ok(install > 0, "run.sh does not copy your own certificate");
  assert.ok(
    render > install,
    "run.sh renders nginx's configuration before it copies your own certificate",
  );
  assert.match(
    script,
    /if \[ -n "\$\{SSL_CERTIFICATE_FILE:-\}\$\{SSL_CERTIFICATE_KEY_FILE:-\}" \]; then\n {2}oneuptime-ingress host-certificate --install \/etc\/nginx\/certs \|\| true\nfi/,
  );
});
