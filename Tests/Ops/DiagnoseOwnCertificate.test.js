"use strict";

/**
 * HelmChart/Public/diagnose.sh checks your own certificate for host
 * (check_own_certificate, #12971).
 *
 * With ssl.certificate.existingSecret the gateway serves host over HTTPS
 * with the certificate and key in that Secret. The chart's notes can say a
 * Secret is not there, but not whether its key is the certificate's or the
 * certificate covers host: the gateway checks that, and diagnose.sh runs the
 * same check in a gateway pod (oneuptime-ingress host-certificate --check,
 * or node HostCertificate.js --check in a gateway image from before the
 * certificate sidecar was written in Rust) and reports each line it prints,
 * with the gateway's own id.
 *
 * The script's functions are sourced with a fake kubectl, and the check the
 * pod runs is the real packages/Nginx/HostCertificate.js, whose lines the
 * Rust sidecar's check prints too (rust/crates/ou-ingress), run here with
 * this machine's node against certificates made with openssl when the suite
 * starts. Nothing reaches a cluster. The last tests run the whole script
 * against a fake cluster (Utils/FakeKubectl.js).
 */

const { X509Certificate } = require("crypto");
const { execFileSync, spawnSync } = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  DIAGNOSE,
  deployment,
  healthyCluster,
  runDiagnose,
} = require("./Utils/FakeKubectl");

const REPO_ROOT = path.resolve(__dirname, "../..");
const HOST_CERTIFICATE = path.join(
  REPO_ROOT,
  "packages/Nginx/HostCertificate.js",
);
const HOST = "oneuptime.example.com";
const POD = "oneuptime-nginx-6d9f7c5b8-x2k4q";
const SECRET_FILE = "/etc/oneuptime/host-certificate/tls.crt";
// What a gateway pod runs: the Rust sidecar's check, or Node's in an older image.
const OWN_CERTIFICATE_CHECK =
  "if command -v oneuptime-ingress >/dev/null 2>&1; then exec oneuptime-ingress host-certificate --check; fi; exec node /usr/src/app/HostCertificate.js --check";

const hasBash = spawnSync("bash", ["--version"]).status === 0;
const hasOpenssl = spawnSync("openssl", ["version"]).status === 0;
const describeWithTools = hasBash && hasOpenssl ? describe : describe.skip;

let workDir;

const openssl = (args) => {
  execFileSync("openssl", args, { cwd: workDir, stdio: "pipe" });
};

/*
 * A certificate of its own key, for `names`, valid for `days`: <name>.crt
 * and <name>.key in the work folder.
 */
const makeCertificate = (name, names, days) => {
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
    certificate: path.join(workDir, `${name}.crt`),
    key: path.join(workDir, `${name}.key`),
  };
};

// The day a certificate expires, as the gateway's check writes it.
const expiryDayOf = (file) => {
  return new Date(new X509Certificate(fs.readFileSync(file)).validTo)
    .toISOString()
    .slice(0, 10);
};

const quoted = (text) => {
  return `'${String(text).replace(/'/g, "'\\''")}'`;
};

/*
 * Runs check_own_certificate, sourced, against a gateway described by
 * `given`:
 *   file     SSL_CERTIFICATE_FILE in the gateway Deployment ("" for none)
 *   pod      the gateway pod first_ready_pod finds ("" for none)
 *   access   ACCESS_EXEC, as check_access left it (yes by default)
 *   exec     what kubectl exec does: { pair: { certificate, key } } runs the
 *            real check with those files; { output } prints it; { error }
 *            fails with it as kubectl's error; { sleep } answers nothing for
 *            that many seconds
 *   timeout  OWN_CERTIFICATE_TIMEOUT
 * and returns its output, the findings it added (ID|SEVERITY|COMPONENT|
 * MESSAGE|ACTION), what kubectl exec was asked, and ACCESS_EXEC after it.
 */
const runCheck = (given) => {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "diagnose-own-certificate-"),
  );
  const at = (name) => {
    return path.join(directory, name);
  };
  const exec = given.exec || { output: "" };

  try {
    fs.writeFileSync(
      at("file.txt"),
      given.file === undefined ? "" : given.file,
    );
    fs.writeFileSync(at("pod.txt"), given.pod === undefined ? POD : given.pod);
    fs.writeFileSync(at("output.txt"), exec.output || "");
    fs.writeFileSync(at("error.txt"), exec.error || "");

    let execBody;

    if (exec.pair) {
      execBody = [
        `  SSL_CERTIFICATE_FILE=${quoted(exec.pair.certificate)} SSL_CERTIFICATE_KEY_FILE=${quoted(exec.pair.key)} HOST=${quoted(exec.host || HOST)} ${quoted(process.execPath)} ${quoted(HOST_CERTIFICATE)} --check 2>"$KUBE_ERR_FILE"`,
      ];
    } else if (exec.error) {
      execBody = [
        `  cat ${quoted(at("error.txt"))} > "$KUBE_ERR_FILE"`,
        "  return 1",
      ];
    } else if (exec.sleep) {
      execBody = [`  sleep ${Number(exec.sleep)}`];
    } else {
      execBody = [`  cat ${quoted(at("output.txt"))}`];
    }

    const script = [
      `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
      "NAMESPACE=oneuptime",
      "RELEASE=oneuptime",
      `KUBE_ERR_FILE=${quoted(at("kube-error.txt"))}`,
      `ACCESS_EXEC=${given.access || "yes"}`,
      given.timeout ? `OWN_CERTIFICATE_TIMEOUT=${Number(given.timeout)}` : "",
      "kc() {",
      `  echo "$@" >> ${quoted(at("kc-args.txt"))}`,
      '  case "$1 $2 $3" in',
      `    "get deployment oneuptime-nginx") cat ${quoted(at("file.txt"))} ;;`,
      "    *) return 1 ;;",
      "  esac",
      "}",
      "first_ready_pod() {",
      `  echo "$1" >> ${quoted(at("selectors.txt"))}`,
      `  cat ${quoted(at("pod.txt"))}`,
      "}",
      "kc_exec() {",
      `  printf '%s\\n' "$@" > ${quoted(at("exec-args.txt"))}`,
    ]
      .concat(execBody)
      .concat([
        "}",
        "check_own_certificate",
        'for i in "${!FINDINGS[@]}"; do echo "FINDING ${FINDING_IDS[$i]}|${FINDINGS[$i]}"; done',
        'echo "ACCESS_EXEC=$ACCESS_EXEC"',
      ])
      .join("\n");
    const result = spawnSync("bash", ["--norc", "-c", script], {
      cwd: directory,
      encoding: "utf8",
      env: { PATH: process.env.PATH, HOME: directory },
      timeout: 60000,
    });
    const readIf = (name) => {
      return fs.existsSync(at(name)) ? fs.readFileSync(at(name), "utf8") : "";
    };

    return {
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
      findings: result.stdout
        .split("\n")
        .filter((line) => {
          return line.startsWith("FINDING ");
        })
        .map((line) => {
          return line.slice("FINDING ".length);
        }),
      execArgs: readIf("exec-args.txt").split("\n").filter(Boolean),
      selectors: readIf("selectors.txt"),
      accessExec: (/ACCESS_EXEC=(\w+)/.exec(result.stdout) || [])[1],
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

beforeAll(() => {
  if (!hasOpenssl) {
    return;
  }
  workDir = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-own-certificate-"),
  );
});

afterAll(() => {
  if (workDir) {
    fs.rmSync(workDir, { recursive: true, force: true });
  }
});

describeWithTools("diagnose.sh checks your own certificate for host", () => {
  let good;
  let other;
  let soon;
  let elsewhere;

  beforeAll(() => {
    good = makeCertificate("good", [HOST], 365);
    other = makeCertificate("other", [HOST], 365);
    soon = makeCertificate("soon", [HOST], 7);
    elsewhere = makeCertificate("elsewhere", ["status.example.org"], 365);
  });

  test("without ssl.certificate.existingSecret it checks nothing and says nothing", () => {
    const result = runCheck({ file: "", exec: { pair: good } });

    expect(result.status).toBe(0);
    expect(result.stdout).not.toContain("Your own certificate");
    expect(result.findings).toEqual([]);
    expect(result.selectors).toBe("");
    expect(result.execArgs).toEqual([]);
  });

  test("a pair the gateway can serve is said OK, with no finding", () => {
    const result = runCheck({ file: SECRET_FILE, exec: { pair: good } });

    expect(result.status).toBe(0);
    expect(result.stdout).toContain("== Your own certificate for host ==");
    expect(result.stdout).toContain(`pod: ${POD}`);
    expect(result.stdout).toContain(
      `OK    HOST (${HOST}) is served with the certificate in ${good.certificate}, issued by Example Corp for ${HOST}; it expires on ${expiryDayOf(good.certificate)}.`,
    );
    expect(result.findings).toEqual([]);
    // The gateway's own check, in a gateway pod.
    expect(result.selectors.trim()).toBe("app=oneuptime-nginx");
    expect(result.execArgs).toEqual([POD, "sh", "-c", OWN_CERTIFICATE_CHECK]);
  });

  test("a key that is not the certificate's is critical, with the gateway's id and its fix", () => {
    const result = runCheck({
      file: SECRET_FILE,
      exec: { pair: { certificate: good.certificate, key: other.key } },
    });

    expect(result.findings).toEqual([
      `own-certificate-key-mismatch|CRIT|nginx|The private key in ${other.key} is not the key of the certificate in ${good.certificate}, so nginx cannot serve them.|Put the key the certificate was issued with in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name: for a pair, openssl x509 -noout -pubkey -in cert.pem and openssl pkey -pubout -in key.pem print the same public key.`,
    ]);
    expect(result.stdout).toContain("CRIT  The private key in");
    expect(result.stdout).not.toContain("OK    HOST");
  });

  test("a certificate whose names do not cover host is critical", () => {
    const result = runCheck({ file: SECRET_FILE, exec: { pair: elsewhere } });

    const expected = `own-certificate-wrong-name|CRIT|nginx|The certificate in ${elsewhere.certificate} is for status.example.org, which does not cover ${HOST}, HOST's name, so browsers refuse it.|Put a certificate whose names cover HOST in `;

    expect(result.findings).toHaveLength(1);
    expect(result.findings[0].slice(0, expected.length)).toBe(expected);
  });

  test("a certificate that expires within 14 days is a warning, and still served", () => {
    const result = runCheck({ file: SECRET_FILE, exec: { pair: soon } });

    expect(result.findings).toEqual([
      expect.stringMatching(
        /^own-certificate-expiring\|WARN\|nginx\|The certificate in .* expires on \d{4}-\d{2}-\d{2}, in [67] days\.\|Put the renewed certificate and its key in /,
      ),
    ]);
    expect(result.stdout).toContain(`OK    HOST (${HOST}) is served with`);
  });

  test("each line the gateway prints is read: stop is CRIT, warn is WARN, an id that is not kebab-case is own-certificate", () => {
    const result = runCheck({
      file: SECRET_FILE,
      exec: {
        output: [
          `stop|own-certificate-file-missing|SSL_CERTIFICATE_FILE names ${SECRET_FILE}, which does not exist.|Put HOST's certificate in the Secret.`,
          "warn|Not_An_Id|Something to look at.|",
          "warn|own--certificate|Something else.|Do this.",
          "",
        ].join("\n"),
      },
    });

    expect(result.findings).toEqual([
      `own-certificate-file-missing|CRIT|nginx|SSL_CERTIFICATE_FILE names ${SECRET_FILE}, which does not exist.|Put HOST's certificate in the Secret.`,
      // No fix of its own: the Secret is where it is fixed.
      "own-certificate|WARN|nginx|Something to look at.|Put a certificate for host, followed by its chain, and its private key in the Secret ssl.certificate.existingSecret names: the gateway serves them within a minute or two.",
      "own-certificate|WARN|nginx|Something else.|Do this.",
    ]);
  });

  test("output it cannot read is a check that could not run, never a pass", () => {
    const result = runCheck({
      file: SECRET_FILE,
      exec: { output: "something else entirely\n" },
    });

    expect(result.findings).toEqual([
      expect.stringMatching(
        /^own-certificate-unchecked\|SKIP\|nginx\|The gateway's check of your own certificate for host \(ssl\.certificate\.existingSecret\) said nothing this script reads/,
      ),
    ]);
    expect(result.stdout).not.toContain("OK ");
  });

  test("with no running gateway pod it says it could not check", () => {
    const result = runCheck({ file: SECRET_FILE, pod: "" });

    expect(result.findings).toEqual([
      "own-certificate-unchecked|SKIP|nginx|No gateway pod (oneuptime-nginx) is running, so whether it can serve your own certificate for host (ssl.certificate.existingSecret) was not checked|kubectl -n oneuptime describe pod -l app=oneuptime-nginx, and read its events and logs.",
    ]);
    expect(result.execArgs).toEqual([]);
  });

  test("where Kubernetes lets nobody exec into pods it runs nothing, and the access check has said so", () => {
    const result = runCheck({
      file: SECRET_FILE,
      access: "no",
      exec: { pair: good },
    });

    expect(result.stdout).toContain(
      "Not checked: Kubernetes does not let you exec into pods in oneuptime.",
    );
    expect(result.findings).toEqual([]);
    expect(result.execArgs).toEqual([]);
  });

  test("an exec Kubernetes refuses is said once, as the checks that exec say it", () => {
    const result = runCheck({
      file: SECRET_FILE,
      exec: {
        error: `Error from server (Forbidden): pods "${POD}" is forbidden: User "viewer" cannot create resource "pods/exec" in API group "" in the namespace "oneuptime"\n`,
      },
    });

    expect(result.findings).toEqual([
      expect.stringMatching(
        /^access-exec-refused\|SKIP\|access\|Kubernetes does not let you exec into pods in namespace oneuptime \(Error from server \(Forbidden\)/,
      ),
    ]);
    expect(result.accessExec).toBe("no");
  });

  test("an exec that fails otherwise is a check that could not run, with kubectl's error", () => {
    const result = runCheck({
      file: SECRET_FILE,
      exec: {
        error:
          'error: unable to upgrade connection: container not found ("oneuptime-nginx")\n',
      },
    });

    expect(result.findings).toEqual([
      `own-certificate-unchecked|SKIP|nginx|Could not run oneuptime-ingress host-certificate --check in the gateway pod ${POD} (error: unable to upgrade connection: container not found ("oneuptime-nginx")), so whether it can serve your own certificate for host (ssl.certificate.existingSecret) was not checked|Read the gateway's log (kubectl -n oneuptime logs ${POD}): it says why it cannot serve your certificate, when it cannot. A gateway image older than the chart serves no certificate of yours at all: run the image of the chart's own version (image.tag).`,
    ]);
    expect(result.accessExec).toBe("yes");
  });

  test("a gateway image older than the chart is named as such", () => {
    const result = runCheck({
      file: SECRET_FILE,
      exec: {
        error: [
          "node:internal/modules/cjs/loader:1228",
          "  throw err;",
          "  ^",
          "",
          "Error: Cannot find module '/usr/src/app/HostCertificate.js'",
          "    at Module._resolveFilename (node:internal/modules/cjs/loader:1225:15)",
          "",
          "Node.js v26.13.1",
          "command terminated with exit code 1",
          "",
        ].join("\n"),
      },
    });

    expect(result.findings).toEqual([
      expect.stringContaining(
        `own-certificate-unchecked|SKIP|nginx|Could not run oneuptime-ingress host-certificate --check in the gateway pod ${POD} (its image has no check of your own certificate: it is older than the chart)`,
      ),
    ]);
  });

  test("a gateway pod that does not answer in time is a check that could not run", () => {
    const result = runCheck({
      file: SECRET_FILE,
      timeout: 1,
      exec: { sleep: 5 },
    });

    expect(result.findings).toEqual([
      expect.stringContaining(
        `own-certificate-unchecked|SKIP|nginx|Could not run oneuptime-ingress host-certificate --check in the gateway pod ${POD} (the gateway pod did not answer within 1 seconds)`,
      ),
    ]);
  });

  test("it runs after the address people open is checked", () => {
    const source = fs.readFileSync(DIAGNOSE, "utf8");
    const main = source.slice(source.lastIndexOf("\ndiscover\n"));

    expect(main).toContain(
      "\ncheck_external_address\ncheck_own_certificate\ncheck_images\n",
    );
  });
});

describeWithTools(
  "diagnose.sh, run whole, with your own certificate for host",
  () => {
    // A healthy cluster whose gateway serves your own certificate.
    const withOwnCertificate = (lines) => {
      const cluster = healthyCluster();
      const gateway = deployment({ name: "oneuptime-nginx" });

      gateway.spec.template = {
        metadata: { labels: { app: "oneuptime-nginx" } },
        spec: {
          containers: [
            {
              name: "oneuptime-nginx",
              image: "oneuptime/nginx:18.4.0",
              env: [
                { name: "HOST", value: HOST },
                { name: "SSL_CERTIFICATE_FILE", value: SECRET_FILE },
                {
                  name: "SSL_CERTIFICATE_KEY_FILE",
                  value: "/etc/oneuptime/host-certificate/tls.key",
                },
              ],
            },
          ],
        },
      };
      cluster.deployments = (cluster.deployments || []).concat([gateway]);
      cluster.exec = [
        {
          pod: "^oneuptime-nginx-",
          command: "^sh -c .*oneuptime-ingress host-certificate --check",
          stdout: lines.join("\n") + "\n",
        },
      ].concat(cluster.exec);

      return cluster;
    };

    const MISMATCH = `stop|own-certificate-key-mismatch|The private key in /etc/oneuptime/host-certificate/tls.key is not the key of the certificate in ${SECRET_FILE}, so nginx cannot serve them.|Put the key the certificate was issued with in the Secret ssl.certificate.existingSecret names.`;

    test("a pair the gateway cannot serve is in the summary, and fails the run", () => {
      const result = runDiagnose(withOwnCertificate([MISMATCH]));

      expect(result.unanswered).toBe("");
      expect(result.status).toBe(1);
      expect(result.findings).toContainEqual({
        severity: "CRIT",
        component: "nginx",
        message: `The private key in /etc/oneuptime/host-certificate/tls.key is not the key of the certificate in ${SECRET_FILE}, so nginx cannot serve them.`,
        action:
          "Put the key the certificate was issued with in the Secret ssl.certificate.existingSecret names.",
      });
    });

    test("--json names it by the gateway's id", () => {
      const result = runDiagnose(withOwnCertificate([MISMATCH]), ["--json"]);
      const report = JSON.parse(result.stdout);

      expect(
        report.findings.filter((entry) => {
          return entry.id.startsWith("own-certificate");
        }),
      ).toEqual([
        expect.objectContaining({
          id: "own-certificate-key-mismatch",
          level: "fix",
          source: "host",
          component: "nginx",
        }),
      ]);
    });

    test("a pair it can serve adds nothing to a healthy run", () => {
      const result = runDiagnose(
        withOwnCertificate([
          `ok|own-certificate-valid|HOST (${HOST}) is served with the certificate in ${SECRET_FILE}, issued by Example Corp for ${HOST}; it expires on 2027-12-01.|`,
        ]),
      );

      expect(result.unanswered).toBe("");
      expect(result.status).toBe(0);
      expect(result.findings).toEqual([]);
      expect(result.report).toContain(
        `OK    HOST (${HOST}) is served with the certificate in ${SECRET_FILE}`,
      );
    });
  },
);
