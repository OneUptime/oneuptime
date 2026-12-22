/**
 * Certificates for the tests of your own certificate for HOST (#12971),
 * made with openssl in a folder of their own: EC keys, which openssl makes
 * at once. `hasOpenssl` says whether it can; tests that need them skip
 * without it.
 */

const { execFileSync, spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const hasOpenssl = (() => {
  const probe = spawnSync("openssl", ["version"], { encoding: "utf8" });

  return !probe.error && probe.status === 0;
})();

const EC_KEY = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1"];

/*
 * Makes the certificates in a new folder, and returns { directory, read,
 * path, cleanUp, ...names }: each name { certificate, key } is the paths of a
 * certificate file and its key file.
 *
 *   good        oneuptime.acme.com, self-signed by Acme Corp, a year
 *   other       the same name, with a key of its own
 *   soon        oneuptime.acme.com, 7 days
 *   wildcard    *.acme.com
 *   address     the IP address 203.0.113.10
 *   elsewhere   status.example.org
 *   chained     oneuptime.acme.com, issued by Acme Root CA: its file holds
 *               the certificate and then the root's; `reversed` the root's
 *               first
 *   encrypted   good's key, with a passphrase
 */
function makeTestCertificates() {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-own-certificate-"),
  );
  const at = (name) => {
    return path.join(directory, name);
  };
  const openssl = (args) => {
    execFileSync("openssl", args, { cwd: directory, stdio: "pipe" });
  };
  const selfSigned = (name, subject, altNames, days) => {
    openssl(
      ["req", "-x509"].concat(EC_KEY, [
        "-nodes",
        "-keyout",
        at(`${name}.key`),
        "-out",
        at(`${name}.crt`),
        "-days",
        String(days),
        "-subj",
        subject,
        "-addext",
        `subjectAltName=${altNames}`,
      ]),
    );

    return { certificate: at(`${name}.crt`), key: at(`${name}.key`) };
  };

  const made = {
    good: selfSigned(
      "good",
      "/O=Acme Corp/CN=oneuptime.acme.com",
      "DNS:oneuptime.acme.com",
      365,
    ),
    other: selfSigned(
      "other",
      "/O=Acme Corp/CN=oneuptime.acme.com",
      "DNS:oneuptime.acme.com",
      365,
    ),
    soon: selfSigned(
      "soon",
      "/O=Acme Corp/CN=oneuptime.acme.com",
      "DNS:oneuptime.acme.com",
      7,
    ),
    wildcard: selfSigned(
      "wildcard",
      "/O=Acme Corp/CN=*.acme.com",
      "DNS:*.acme.com",
      365,
    ),
    address: selfSigned(
      "address",
      "/O=Acme Corp/CN=203.0.113.10",
      "IP:203.0.113.10",
      365,
    ),
    elsewhere: selfSigned(
      "elsewhere",
      "/O=Example Org/CN=status.example.org",
      "DNS:status.example.org",
      365,
    ),
  };

  // A root, and a certificate it issued.
  openssl(
    ["req", "-x509"].concat(EC_KEY, [
      "-nodes",
      "-keyout",
      at("root.key"),
      "-out",
      at("root.crt"),
      "-days",
      "730",
      "-subj",
      "/O=Acme Corp/CN=Acme Root CA",
      "-addext",
      "basicConstraints=critical,CA:TRUE",
    ]),
  );
  openssl(
    ["req", "-new"].concat(EC_KEY, [
      "-nodes",
      "-keyout",
      at("chained.key"),
      "-out",
      at("chained.csr"),
      "-subj",
      "/CN=oneuptime.acme.com",
    ]),
  );
  fs.writeFileSync(
    at("chained.ext"),
    "subjectAltName=DNS:oneuptime.acme.com\n",
  );
  openssl([
    "x509",
    "-req",
    "-in",
    at("chained.csr"),
    "-CA",
    at("root.crt"),
    "-CAkey",
    at("root.key"),
    "-CAcreateserial",
    "-out",
    at("chained-leaf.crt"),
    "-days",
    "365",
    "-extfile",
    at("chained.ext"),
  ]);
  const leaf = fs.readFileSync(at("chained-leaf.crt"), "utf8");
  const root = fs.readFileSync(at("root.crt"), "utf8");

  fs.writeFileSync(at("chained.crt"), `${leaf}${root}`);
  fs.writeFileSync(at("reversed.crt"), `${root}${leaf}`);
  made.chained = { certificate: at("chained.crt"), key: at("chained.key") };
  made.reversed = { certificate: at("reversed.crt"), key: at("chained.key") };

  openssl([
    "pkey",
    "-in",
    made.good.key,
    "-aes256",
    "-passout",
    "pass:secret",
    "-out",
    at("encrypted.key"),
  ]);
  made.encrypted = {
    certificate: made.good.certificate,
    key: at("encrypted.key"),
  };

  return Object.assign(made, {
    directory,
    path: at,
    read: (file) => {
      return fs.readFileSync(file, "utf8");
    },
    cleanUp: () => {
      fs.rmSync(directory, { recursive: true, force: true });
    },
  });
}

module.exports = { hasOpenssl, makeTestCertificates };
