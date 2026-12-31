/**
 * Post-quantum hybrid TLS key exchange (ML-KEM), configurable TLS protocol
 * policy, and TLS handshake observability in the ingress access log.
 *
 * Covers:
 *  - nginx.conf log_format main records tls_proto, tls_cipher, and tls_group
 *    ($ssl_curve) while preserving req=$oneuptime_request_id at the end.
 *  - default.conf.template declares http{}-level ssl_protocols and
 *    ssl_ecdh_curve so every HTTPS server block inherits them.
 *  - envsubst-on-templates.sh normalizes NGINX_SSL_PROTOCOLS and
 *    NGINX_SSL_ECDH_CURVE and falls back safely on deprecated or malformed
 *    inputs, and leaves out the groups the OpenSSL its nginx links does not
 *    know (#13985), which a stand-in nginx on PATH (StubNginx.js) stands for.
 *  - docker-compose.base.yml and HelmChart/Public/oneuptime pass both settings
 *    through with safe defaults.
 *  - When a modern nginx binary (with OpenSSL 3.5+) is available (such as in
 *    the ingress image CI job), live TLS handshakes verify X25519MLKEM768,
 *    SecP256r1MLKEM768, SecP384r1MLKEM1024, classical fallback, TLS 1.1
 *    rejection, and the tls_group access-log field.
 */

const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const tls = require("node:tls");
const { spawn, spawnSync } = require("node:child_process");

const {
  DEFAULT_NGINX_SSL_ECDH_CURVE,
  DEFAULT_NGINX_SSL_PROTOCOLS,
  NGINX_DIRECTORY,
  getDirectives,
  ingressListenEnvironment,
  primaryHttp2Environment,
  primaryServerNameEnvironment,
  readNginxConf,
  readTemplate,
  sslTlsEnvironment,
  resolverValidEnvironment,
  stripComments,
  withoutOtlpGrpcPort,
  withoutProxyProtocol,
  withoutTrustedEdgeOnly,
} = require("./NginxConfigParser");
const {
  defaultConfInPrefix,
  mainConfIn,
  nginxSkipReason,
} = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");
const {
  pathWith,
  pathWithoutNginx,
  scriptPath,
  stubNginx,
} = require("./StubNginx");

const REPOSITORY_ROOT = path.resolve(NGINX_DIRECTORY, "..", "..");
const SCRIPT_PATH = path.join(NGINX_DIRECTORY, "envsubst-on-templates.sh");
const template = readTemplate();
const nginxConf = readNginxConf();

function isOnPath(binary) {
  const probe = spawnSync(binary, ["--version"], { encoding: "utf8" });

  return !probe.error && probe.status === 0;
}

const hasEnvsubst = isOnPath("envsubst");
const hasOpenSsl = (() => {
  const probe = spawnSync("openssl", ["version"], { encoding: "utf8" });

  return !probe.error && probe.status === 0;
})();

const nodeSupportsMlKem = (() => {
  try {
    tls.createSecureContext({
      ecdhCurve: "X25519MLKEM768:SecP256r1MLKEM768:SecP384r1MLKEM1024",
    });

    return true;
  } catch {
    return false;
  }
})();

/*
 * The real script over the template. `nginxPath` is the PATH it runs with,
 * where it finds the nginx it asks whether it takes NGINX_SSL_ECDH_CURVE: by
 * default one that takes every list, as the image's takes the default.
 */
function renderWithRealScript(extraEnv = {}, nginxPath = scriptPath()) {
  const workDir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-pqc-"));

  try {
    const templateDir = path.join(workDir, "templates");
    const outputDir = path.join(workDir, "conf.d");

    fs.mkdirSync(templateDir, { recursive: true });
    fs.mkdirSync(outputDir, { recursive: true });
    fs.copyFileSync(
      path.join(NGINX_DIRECTORY, "default.conf.template"),
      path.join(templateDir, "default.conf.template"),
    );

    const env = {
      PATH: nginxPath,
      NGINX_ENVSUBST_TEMPLATE_DIR: templateDir,
      NGINX_ENVSUBST_OUTPUT_DIR: outputDir,
      HOST: "oneuptime.example.com",
      APP_PORT: "3002",
      HOME_PORT: "1444",
      BILLING_ENABLED: "false",
      NGINX_LISTEN_ADDRESS: "127.0.0.1:",
      NGINX_LISTEN_OPTIONS: "",
      NGINX_RESOLVER: "127.0.0.11",
      SERVER_APP_HOSTNAME: "app",
      SERVER_HOME_HOSTNAME: "home",
      ...extraEnv,
    };

    const result = spawnSync("sh", [SCRIPT_PATH], {
      encoding: "utf8",
      env,
    });

    assert.equal(
      result.status,
      0,
      `envsubst-on-templates.sh failed: ${result.stderr}\n${result.stdout}`,
    );

    const rendered = fs.readFileSync(
      path.join(outputDir, "default.conf"),
      "utf8",
    );

    return {
      rendered,
      stdout: result.stdout,
      stderr: result.stderr,
    };
  } finally {
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

test("nginx.conf logs tls_proto, tls_cipher, and tls_group ($ssl_curve) before req=$oneuptime_request_id", () => {
  const match = stripComments(nginxConf).match(
    /log_format\s+main\s+([\s\S]*?);/,
  );

  assert.ok(match, "log_format main missing in nginx.conf");
  const body = match[1];

  assert.ok(body.includes('tls_proto="$ssl_protocol"'), body);
  assert.ok(body.includes('tls_cipher="$ssl_cipher"'), body);
  assert.ok(body.includes('tls_group="$ssl_curve"'), body);
  assert.match(body, /'req=\$oneuptime_request_id'$/);
});

test("default.conf.template configures http-level ssl_protocols, ECDHE ssl_ciphers, and ssl_ecdh_curve", () => {
  assert.deepEqual(getDirectives(template, "ssl_protocols"), [
    "ssl_protocols ${NGINX_SSL_PROTOCOLS};",
  ]);
  assert.deepEqual(getDirectives(template, "ssl_ciphers"), [
    "ssl_ciphers ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384:ECDHE-ECDSA-CHACHA20-POLY1305:ECDHE-RSA-CHACHA20-POLY1305:ECDHE-ECDSA-AES128-SHA256:ECDHE-RSA-AES128-SHA256:ECDHE-ECDSA-AES256-SHA384:ECDHE-RSA-AES256-SHA384;",
  ]);
  assert.deepEqual(getDirectives(template, "ssl_prefer_server_ciphers"), [
    "ssl_prefer_server_ciphers off;",
  ]);
  assert.deepEqual(getDirectives(template, "ssl_ecdh_curve"), [
    "ssl_ecdh_curve ${NGINX_SSL_ECDH_CURVE};",
  ]);
});

test(
  "envsubst-on-templates.sh renders default TLS 1.2/1.3 and hybrid ML-KEM groups when unset",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const { rendered, stderr } = renderWithRealScript();

    assert.deepEqual(getDirectives(rendered, "ssl_protocols"), [
      `ssl_protocols ${DEFAULT_NGINX_SSL_PROTOCOLS};`,
    ]);
    assert.deepEqual(getDirectives(rendered, "ssl_ecdh_curve"), [
      `ssl_ecdh_curve ${DEFAULT_NGINX_SSL_ECDH_CURVE};`,
    ]);
    assert.equal(stderr.trim(), "");
  },
);

test(
  "envsubst-on-templates.sh accepts TLSv1.3-only, normalized TLSv1.2/TLSv1.3, and rejects deprecated or unsafe values",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const tls13Only = renderWithRealScript({
      NGINX_SSL_PROTOCOLS: "  tlsv1.3  ",
    });

    assert.deepEqual(getDirectives(tls13Only.rendered, "ssl_protocols"), [
      "ssl_protocols TLSv1.3;",
    ]);
    assert.equal(
      sslTlsEnvironment({ protocols: "  tlsv1.3  " }).NGINX_SSL_PROTOCOLS,
      "TLSv1.3",
    );

    const reversed = renderWithRealScript({
      NGINX_SSL_PROTOCOLS: "TLSv1.3   TLSv1.2",
    });

    assert.deepEqual(getDirectives(reversed.rendered, "ssl_protocols"), [
      "ssl_protocols TLSv1.2 TLSv1.3;",
    ]);

    for (const bad of [
      "TLSv1.1 TLSv1.2 TLSv1.3",
      "SSLv3",
      "TLSv1.3; return 200",
    ]) {
      const result = renderWithRealScript({ NGINX_SSL_PROTOCOLS: bad });

      assert.deepEqual(
        getDirectives(result.rendered, "ssl_protocols"),
        [`ssl_protocols ${DEFAULT_NGINX_SSL_PROTOCOLS};`],
        `bad NGINX_SSL_PROTOCOLS=${bad} must fall back to default`,
      );
      assert.match(result.stderr, /WARNING: NGINX_SSL_PROTOCOLS/);
      assert.equal(
        sslTlsEnvironment({ protocols: bad }).NGINX_SSL_PROTOCOLS,
        DEFAULT_NGINX_SSL_PROTOCOLS,
      );
    }
  },
);

test(
  "envsubst-on-templates.sh validates NGINX_SSL_ECDH_CURVE and rejects whitespace or nginx syntax injection",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    for (const valid of [
      "X25519MLKEM768:X25519:prime256v1",
      "auto",
      "  SecP256r1MLKEM768:SecP384r1MLKEM1024:P-256:P-384  ",
    ]) {
      const result = renderWithRealScript({ NGINX_SSL_ECDH_CURVE: valid });

      assert.deepEqual(getDirectives(result.rendered, "ssl_ecdh_curve"), [
        `ssl_ecdh_curve ${valid.trim()};`,
      ]);
      assert.equal(result.stderr.trim(), "");
      assert.equal(
        sslTlsEnvironment({ ecdhCurve: valid }).NGINX_SSL_ECDH_CURVE,
        valid.trim(),
      );
    }

    for (const invalid of [
      "X25519; worker_processes 1",
      "X25519 prime256v1",
      'X25519"quote',
      ":::",
    ]) {
      const result = renderWithRealScript({ NGINX_SSL_ECDH_CURVE: invalid });

      assert.deepEqual(
        getDirectives(result.rendered, "ssl_ecdh_curve"),
        [`ssl_ecdh_curve ${DEFAULT_NGINX_SSL_ECDH_CURVE};`],
        `invalid NGINX_SSL_ECDH_CURVE=${invalid} must fall back to default`,
      );
      assert.match(result.stderr, /WARNING: NGINX_SSL_ECDH_CURVE/);
      assert.equal(
        sslTlsEnvironment({ ecdhCurve: invalid }).NGINX_SSL_ECDH_CURVE,
        DEFAULT_NGINX_SSL_ECDH_CURVE,
      );
    }
  },
);

/*
 * OpenSSL refuses a whole group list for one group it does not know, and
 * nginx then does not start (#13985): the default list's ML-KEM groups on an
 * OpenSSL before 3.5, such as Iron Bank's nginx-alpine's, or a typo in an
 * operator's list. envsubst-on-templates.sh asks the nginx in the image
 * first, with `nginx -t` on a config of its own, and keeps the groups it
 * takes. Here a stand-in nginx on PATH (StubNginx.js) knows the groups an
 * OpenSSL 3.0 knows, and refuses a list with any other.
 */
const OPENSSL_3_0_GROUPS = [
  "X25519",
  "X448",
  "prime256v1",
  "secp384r1",
  "secp521r1",
  "P-256",
  "P-384",
  "P-521",
  "ffdhe2048",
  "ffdhe3072",
];
const ML_KEM_GROUPS = [
  "X25519MLKEM768",
  "SecP256r1MLKEM768",
  "SecP384r1MLKEM1024",
];

// The script's render, with `nginx` (a StubNginx.js stand-in, or a PATH) as the nginx it asks.
function renderAskingNginx(nginx, extraEnv = {}) {
  return renderWithRealScript(
    extraEnv,
    typeof nginx === "string" ? nginx : pathWith(nginx.directory),
  );
}

// What a stand-in nginx was asked: [{ args, config }].
function callsOf(nginx) {
  return fs
    .readFileSync(nginx.log, "utf8")
    .split("----\n")
    .filter(Boolean)
    .map((call) => {
      const [first, ...rest] = call.split("\n");

      return { args: first.replace(/^args: /, ""), config: rest.join("\n") };
    });
}

function curveOf(rendered) {
  return getDirectives(rendered, "ssl_ecdh_curve");
}

test(
  "envsubst-on-templates.sh leaves out the default list's ML-KEM groups where nginx's OpenSSL does not know them, keeps the rest in order, and says which",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const nginx = stubNginx({ knownGroups: OPENSSL_3_0_GROUPS });

    try {
      const { rendered, stderr } = renderAskingNginx(nginx);

      assert.deepEqual(curveOf(rendered), [
        "ssl_ecdh_curve X25519:prime256v1:secp384r1:secp521r1;",
      ]);
      assert.equal(
        stderr.trim(),
        `envsubst-on-templates.sh: WARNING: NGINX_SSL_ECDH_CURVE is "${DEFAULT_NGINX_SSL_ECDH_CURVE}", and the OpenSSL this nginx links does not know ${ML_KEM_GROUPS.join(", ")}, so the ingress leaves them out and offers "X25519:prime256v1:secp384r1:secp521r1".`,
      );
    } finally {
      fs.rmSync(nginx.directory, { recursive: true, force: true });
    }
  },
);

test(
  "envsubst-on-templates.sh leaves out a group of the operator's own that nginx does not know, such as a typo, and says it",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const nginx = stubNginx({ knownGroups: OPENSSL_3_0_GROUPS });

    try {
      const { rendered, stderr } = renderAskingNginx(nginx, {
        NGINX_SSL_ECDH_CURVE: "X25519:prime256v:secp384r1",
      });

      assert.deepEqual(curveOf(rendered), ["ssl_ecdh_curve X25519:secp384r1;"]);
      assert.match(
        stderr,
        /WARNING: NGINX_SSL_ECDH_CURVE is "X25519:prime256v:secp384r1", and the OpenSSL this nginx links does not know prime256v, so the ingress leaves it out and offers "X25519:secp384r1"\./,
      );
    } finally {
      fs.rmSync(nginx.directory, { recursive: true, force: true });
    }
  },
);

test(
  "envsubst-on-templates.sh offers auto, OpenSSL's own choice, when nginx knows none of the list's groups",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const nginx = stubNginx({ knownGroups: OPENSSL_3_0_GROUPS });

    try {
      const { rendered, stderr } = renderAskingNginx(nginx, {
        NGINX_SSL_ECDH_CURVE: ML_KEM_GROUPS.join(":"),
      });

      assert.deepEqual(curveOf(rendered), ["ssl_ecdh_curve auto;"]);
      assert.match(
        stderr,
        /WARNING: NGINX_SSL_ECDH_CURVE is "X25519MLKEM768:SecP256r1MLKEM768:SecP384r1MLKEM1024", and the OpenSSL this nginx links knows none of its groups, so the ingress offers "auto", OpenSSL's own choice\./,
      );
    } finally {
      fs.rmSync(nginx.directory, { recursive: true, force: true });
    }
  },
);

test(
  "envsubst-on-templates.sh keeps a list nginx takes as it is, and says nothing",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const nginx = stubNginx({
      knownGroups: OPENSSL_3_0_GROUPS.concat(ML_KEM_GROUPS),
    });

    try {
      const { rendered, stderr } = renderAskingNginx(nginx);

      assert.deepEqual(curveOf(rendered), [
        `ssl_ecdh_curve ${DEFAULT_NGINX_SSL_ECDH_CURVE};`,
      ]);
      assert.equal(stderr.trim(), "");
      // One question, the list itself.
      assert.equal(callsOf(nginx).length, 1);
    } finally {
      fs.rmSync(nginx.directory, { recursive: true, force: true });
    }
  },
);

test(
  "envsubst-on-templates.sh keeps the list as it is where nginx cannot be asked: none on PATH, or one that refuses even prime256v1",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const broken = stubNginx({ knownGroups: [], brokenConfigs: true });

    try {
      for (const nginx of [broken, pathWithoutNginx()]) {
        const { rendered, stderr } = renderAskingNginx(nginx);

        assert.deepEqual(curveOf(rendered), [
          `ssl_ecdh_curve ${DEFAULT_NGINX_SSL_ECDH_CURVE};`,
        ]);
        assert.equal(stderr.trim(), "");
      }

      // The list, then prime256v1: nothing more once that is refused too.
      assert.deepEqual(
        callsOf(broken).map((call) => {
          return /ssl_ecdh_curve (.*);/.exec(call.config)[1];
        }),
        [DEFAULT_NGINX_SSL_ECDH_CURVE, "prime256v1"],
      );
    } finally {
      fs.rmSync(broken.directory, { recursive: true, force: true });
    }
  },
);

test(
  "envsubst-on-templates.sh asks nginx with `nginx -t` on a config of its own whose server takes no handshake, so it needs no certificate, and removes it after",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const nginx = stubNginx({ knownGroups: OPENSSL_3_0_GROUPS });

    try {
      renderAskingNginx(nginx);

      const calls = callsOf(nginx);

      // The list, prime256v1, then each of its seven groups.
      assert.equal(calls.length, 9);

      for (const call of calls) {
        assert.match(call.args, /(^| )-t( |$)/);
        assert.match(call.config, /^\s*ssl_reject_handshake on;$/m);
        assert.doesNotMatch(call.config, /ssl_certificate/);

        const prefix = / -p (\S+)/.exec(call.args)[1];

        assert.equal(fs.existsSync(prefix), false, `${prefix} left behind`);
      }
    } finally {
      fs.rmSync(nginx.directory, { recursive: true, force: true });
    }
  },
);

test(
  "with the image's nginx, envsubst-on-templates.sh leaves out a group no OpenSSL knows, and nginx takes the rest",
  { skip: nginxSkipReason },
  () => {
    const { rendered, stderr } = renderWithRealScript(
      { NGINX_SSL_ECDH_CURVE: "X25519:NotAGroupAnyOpenSslKnows:prime256v1" },
      process.env.PATH,
    );

    assert.deepEqual(curveOf(rendered), ["ssl_ecdh_curve X25519:prime256v1;"]);
    assert.match(
      stderr,
      /does not know NotAGroupAnyOpenSslKnows, so the ingress leaves it out and offers "X25519:prime256v1"/,
    );
  },
);

test("docker-compose.base.yml and Helm chart wire NGINX_SSL_PROTOCOLS and NGINX_SSL_ECDH_CURVE", () => {
  const compose = fs.readFileSync(
    path.join(REPOSITORY_ROOT, "docker-compose.base.yml"),
    "utf8",
  );

  assert.ok(
    compose.includes(
      `NGINX_SSL_PROTOCOLS: \${NGINX_SSL_PROTOCOLS:-${DEFAULT_NGINX_SSL_PROTOCOLS}}`,
    ),
  );
  assert.ok(
    compose.includes(
      `NGINX_SSL_ECDH_CURVE: \${NGINX_SSL_ECDH_CURVE:-${DEFAULT_NGINX_SSL_ECDH_CURVE}}`,
    ),
  );

  const helmNginx = fs.readFileSync(
    path.join(
      REPOSITORY_ROOT,
      "HelmChart",
      "Public",
      "oneuptime",
      "templates",
      "nginx.yaml",
    ),
    "utf8",
  );

  assert.ok(helmNginx.includes("- name: NGINX_SSL_PROTOCOLS"));
  assert.ok(helmNginx.includes("- name: NGINX_SSL_ECDH_CURVE"));

  const schema = JSON.parse(
    fs.readFileSync(
      path.join(
        REPOSITORY_ROOT,
        "HelmChart",
        "Public",
        "oneuptime",
        "values.schema.json",
      ),
      "utf8",
    ),
  );

  assert.deepEqual(schema.properties.nginx.properties.sslProtocols, {
    type: "string",
    enum: ["TLSv1.2 TLSv1.3", "TLSv1.3"],
  });
  assert.deepEqual(schema.properties.nginx.properties.sslEcdhCurve, {
    type: "string",
  });
});

function makeSelfSignedCertificate(directory, hostname) {
  const certificate = path.join(directory, `${hostname}.crt`);
  const key = path.join(directory, `${hostname}.key`);
  const result = spawnSync(
    "openssl",
    [
      "req",
      "-x509",
      "-newkey",
      "ec",
      "-pkeyopt",
      "ec_paramgen_curve:prime256v1",
      "-nodes",
      "-days",
      "1",
      "-subj",
      `/CN=${hostname}`,
      "-addext",
      `subjectAltName=DNS:${hostname}`,
      "-keyout",
      key,
      "-out",
      certificate,
    ],
    { encoding: "utf8" },
  );

  assert.equal(result.status, 0, result.stderr);
  fs.chmodSync(certificate, 0o644);
  fs.chmodSync(key, 0o644);

  return { certificate, key };
}

function tlsRequest({
  port,
  servername,
  ca,
  ecdhCurve,
  ciphers,
  minVersion,
  maxVersion,
}) {
  return new Promise((resolve, reject) => {
    const socket = tls.connect(
      {
        host: "127.0.0.1",
        port,
        servername,
        ca,
        ecdhCurve,
        ciphers,
        minVersion,
        maxVersion,
      },
      () => {
        const protocol = socket.getProtocol();
        const cipher = socket.getCipher();

        socket.write(
          `GET /health HTTP/1.1\r\nHost: ${servername}\r\nConnection: close\r\n\r\n`,
        );

        let response = "";
        socket.setEncoding("utf8");
        socket.on("data", (chunk) => {
          response += chunk;
        });
        socket.on("end", () => {
          resolve({ protocol, cipher, response });
        });
      },
    );

    socket.setTimeout(5000, () => {
      socket.destroy(new Error("TLS request timed out"));
    });
    socket.once("error", reject);
  });
}

test(
  "live: nginx negotiates X25519MLKEM768, SecP256r1MLKEM768, SecP384r1MLKEM1024, classical fallback, rejects TLS 1.1, and logs tls_group",
  {
    skip:
      nginxSkipReason ||
      (!hasEnvsubst && "envsubst not on PATH") ||
      (!hasOpenSsl && "openssl not on PATH") ||
      (!nodeSupportsMlKem && "Node.js OpenSSL does not support ML-KEM groups"),
    timeout: 30000,
  },
  async () => {
    const host = "pqc.oneuptime.test";
    const app = http.createServer((_req, res) => {
      res.writeHead(200, { "Content-Type": "text/plain" });
      res.end("ok");
    });

    await new Promise((resolve) => {
      app.listen(0, "127.0.0.1", resolve);
    });

    const appPort = app.address().port;
    const prefix = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-pqc-live-"),
    );
    let nginx = null;

    try {
      fs.chmodSync(prefix, 0o755);
      fs.mkdirSync(path.join(prefix, "conf.d"));
      fs.mkdirSync(path.join(prefix, "logs"));

      const cert = makeSelfSignedCertificate(prefix, host);
      const ca = fs.readFileSync(cert.certificate);
      const [httpPort, tlsPort] = await reservePorts(2);

      const env = {
        PATH: process.env.PATH,
        HOST: host,
        APP_PORT: String(appPort),
        INGEST_PORT: String(appPort),
        HOME_PORT: String(appPort),
        BILLING_ENABLED: "false",
        NGINX_LISTEN_ADDRESS: "127.0.0.1:",
        NGINX_LISTEN_OPTIONS: "",
        NGINX_RESOLVER: "127.0.0.1",
        NGINX_RESOLVER_VALID: "30s",
        SERVER_APP_HOSTNAME: "127.0.0.1",
        SERVER_APP_REALTIME_HOSTNAME: "127.0.0.1",
        SERVER_INGEST_HOSTNAME: "127.0.0.1",
        SERVER_HOME_HOSTNAME: "127.0.0.1",
        BACKEND_APP_TARGET: "$backend_app",
        BACKEND_APP_REALTIME_TARGET: "$backend_app",
        BACKEND_APP_GRPC_TARGET: "$backend_app_grpc",
        BACKEND_INGEST_TARGET: "$backend_ingest",
        BACKEND_INGEST_GRPC_TARGET: "$backend_ingest_grpc",
        NGINX_UPSTREAM_SERVER_PARAMS: "",
        ...ingressListenEnvironment({
          listenAddress: "127.0.0.1:",
          ipv6: false,
          provisionSsl: true,
        }),
        ...primaryServerNameEnvironment(host),
        ...primaryHttp2Environment("on"),
        ...sslTlsEnvironment(),
        ...resolverValidEnvironment(),
        PROVISION_SSL_CERTIFICATE_DIRECTIVE: `    ssl_certificate ${cert.certificate};`,
        PROVISION_SSL_CERTIFICATE_KEY_DIRECTIVE: `    ssl_certificate_key ${cert.key};`,
      };

      const source = withoutTrustedEdgeOnly(
        withoutProxyProtocol(withoutOtlpGrpcPort(template)),
      )
        .replace(/^[ \t]*server_names_hash_(bucket|max)_size[ \t].*\n/gm, "")
        .replace(
          /^[ \t]*# BEGIN upstream-keepalive[\s\S]*?# END upstream-keepalive\n/gm,
          "",
        )
        .replace(
          /^[ \t]*# BEGIN status-page-proxy-cache[\s\S]*?# END status-page-proxy-cache\n/gm,
          "",
        )
        .replace(
          /^[ \t]*# BEGIN edge-rate-limit[\s\S]*?# END edge-rate-limit\n/gm,
          "",
        );

      const subst = spawnSync(
        "envsubst",
        [
          Object.keys(env)
            .map((name) => {
              return `\${${name}}`;
            })
            .join(" "),
        ],
        { input: source, encoding: "utf8", env },
      );

      assert.equal(subst.status, 0, subst.stderr);

      const rendered = defaultConfInPrefix(
        subst.stdout
          .replace(/\b127\.0\.0\.1:7849\b/g, `127.0.0.1:${httpPort}`)
          .replace(/\b127\.0\.0\.1:7850\b/g, `127.0.0.1:${tlsPort}`),
        prefix,
      );

      // Flush every line immediately in the test copy so access.log can be read
      // without waiting for the 10-second flush timer (strip buffer/flush from
      // both nginx.conf and default.conf so nginx sees matching parameters).
      const testMainConf = mainConfIn(prefix).replace(
        / buffer=64k flush=10s/g,
        "",
      );
      const testRendered = rendered.replace(/ buffer=64k flush=10s/g, "");

      fs.writeFileSync(path.join(prefix, "nginx.conf"), testMainConf);
      fs.writeFileSync(
        path.join(prefix, "conf.d", "default.conf"),
        testRendered,
      );

      nginx = spawn(
        "nginx",
        [
          "-p",
          prefix,
          "-e",
          path.join(prefix, "logs", "startup-error.log"),
          "-c",
          path.join(prefix, "nginx.conf"),
          "-g",
          "daemon off;",
        ],
        { stdio: ["ignore", "pipe", "pipe"] },
      );

      let stderr = "";
      nginx.stderr.on("data", (chunk) => {
        stderr += chunk;
      });

      const deadline = Date.now() + 10000;
      let ready = false;

      while (Date.now() < deadline && nginx.exitCode === null) {
        try {
          await tlsRequest({
            port: tlsPort,
            servername: host,
            ca,
            ecdhCurve: "X25519",
            minVersion: "TLSv1.3",
          });
          ready = true;
          break;
        } catch {
          await new Promise((r) => {
            setTimeout(r, 100);
          });
        }
      }

      assert.ok(ready, `nginx did not accept TLS on ${tlsPort}: ${stderr}`);

      for (const group of [
        "X25519MLKEM768",
        "SecP256r1MLKEM768",
        "SecP384r1MLKEM1024",
        "X25519",
      ]) {
        const res = await tlsRequest({
          port: tlsPort,
          servername: host,
          ca,
          ecdhCurve: group,
          minVersion: "TLSv1.3",
        });

        assert.equal(res.protocol, "TLSv1.3", `group ${group}`);
        assert.match(res.response, /^HTTP\/1\.1 200 /);
      }

      const tls12 = await tlsRequest({
        port: tlsPort,
        servername: host,
        ca,
        minVersion: "TLSv1.2",
        maxVersion: "TLSv1.2",
      });

      assert.equal(tls12.protocol, "TLSv1.2");
      assert.match(
        tls12.cipher.name,
        /^ECDHE-(ECDSA|RSA)-(AES(128|256)-GCM-SHA(256|384)|CHACHA20-POLY1305)$/,
      );

      // An old client that knows no AEAD suite still gets in, with forward secrecy.
      const old = await tlsRequest({
        port: tlsPort,
        servername: host,
        ca,
        ciphers: "ECDHE-ECDSA-AES256-SHA384",
        minVersion: "TLSv1.2",
        maxVersion: "TLSv1.2",
      });
      assert.equal(old.cipher.name, "ECDHE-ECDSA-AES256-SHA384");

      // SHA-1 and static-RSA TLS 1.2 ciphers must be rejected.
      for (const weakCipher of [
        "ECDHE-ECDSA-AES128-SHA",
        "AES256-GCM-SHA384",
      ]) {
        await assert.rejects(
          tlsRequest({
            port: tlsPort,
            servername: host,
            ca,
            ciphers: weakCipher,
            minVersion: "TLSv1.2",
            maxVersion: "TLSv1.2",
          }),
          `weak TLS 1.2 cipher ${weakCipher} must be rejected`,
        );
      }

      await assert.rejects(
        tlsRequest({
          port: tlsPort,
          servername: host,
          ca,
          minVersion: "TLSv1.1",
          maxVersion: "TLSv1.1",
        }),
      );

      const accessLog = fs.readFileSync(
        path.join(prefix, "logs", "access.log"),
        "utf8",
      );

      assert.ok(accessLog.includes('tls_proto="TLSv1.3"'), accessLog);
      assert.ok(accessLog.includes('tls_group="X25519MLKEM768"'), accessLog);
      assert.ok(accessLog.includes('tls_group="SecP256r1MLKEM768"'), accessLog);
      assert.ok(
        accessLog.includes('tls_group="SecP384r1MLKEM1024"'),
        accessLog,
      );
    } finally {
      /*
       * Stopped as RealNginx.js stops a real nginx: SIGTERM, so the master
       * takes its workers down with it, and SIGKILL only if it has not gone
       * in 5 seconds. SIGKILL alone left the workers running with this
       * file's stdout and stderr pipes, so the file never ended, and the
       * Nginx Test workflow's image job timed out.
       */
      if (nginx && nginx.exitCode === null) {
        const exited = new Promise((resolve) => {
          nginx.once("exit", resolve);
        });

        nginx.kill("SIGTERM");

        const stopped = await Promise.race([
          exited.then(() => {
            return true;
          }),
          new Promise((resolve) => {
            setTimeout(() => {
              resolve(false);
            }, 5000);
          }),
        ]);

        if (!stopped) {
          nginx.kill("SIGKILL");
          await exited;
        }
      }
      await new Promise((resolve) => {
        app.closeAllConnections();
        app.close(resolve);
      });
      fs.rmSync(prefix, { recursive: true, force: true });
    }
  },
);
