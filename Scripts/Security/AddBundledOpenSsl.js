"use strict";

/**
 * Adds the OpenSSL that OneUptime's own programs carry to an image's SBOM.
 *
 * The server, the probe, the Runner, the ingress and the voice gateway make
 * their TLS connections with an OpenSSL compiled into them
 * (rust/crates/ou-tls). It is no package of the image, so syft does not list
 * it, and without this no scan would know of a vulnerability in it: not the
 * Vulnerability gate's, not the release's and not the nightly re-scan's.
 *
 * rust/Cargo.lock says which one it is: openssl-src 400.0.3+4.0.4 is OpenSSL
 * 4.0.4. ee/Rust/Cargo.lock has the same (Scripts/GHA/check_ee_rust_lock.sh).
 * Grype finds its vulnerabilities by the CPE.
 *
 *   node Scripts/Security/AddBundledOpenSsl.js <image> <CycloneDX SBOM>
 *
 * <image> is the image's name in the release, such as probe. The SBOM of an
 * image whose programs carry none is left as it is.
 */

const fs = require("fs");
const path = require("path");

const LOCKFILE = "rust/Cargo.lock";
const REPO_ROOT = path.resolve(__dirname, "..", "..");

/*
 * Whether an image's programs carry it, for each image with a program of
 * rust/. The agents do without: they make their connections with rustls.
 */
const IMAGES = Object.freeze({
  app: true,
  "app-enterprise": true,
  nginx: true,
  probe: true,
  runner: true,
  "sip-voice-gateway": true,
  agent: false,
  "resource-ai-agent": false,
});

/*
 * Where a Cargo.lock names it: its version, and the number of the line with
 * it.
 */
function bundledOpenSsl(lock) {
  const lines = lock.split(/\r?\n/);
  const name = lines.indexOf('name = "openssl-src"');
  const version = /^version = "[^"+]+\+([^"]+)"$/.exec(lines[name + 1] || "");

  if (name === -1 || !version) {
    throw new Error(`${LOCKFILE} does not say which OpenSSL openssl-src is.`);
  }
  return { version: version[1], line: name + 2 };
}

function componentOf(version) {
  return {
    "bom-ref": `pkg:generic/openssl@${version}?bundled=oneuptime`,
    type: "library",
    name: "openssl",
    version,
    description: "Compiled into OneUptime's own programs.",
    licenses: [{ license: { id: "Apache-2.0" } }],
    cpe: `cpe:2.3:a:openssl:openssl:${version}:*:*:*:*:*:*:*`,
    purl: `pkg:generic/openssl@${version}`,
  };
}

/*
 * The SBOM with it, once however often it is added.
 */
function withBundledOpenSsl(sbom, image, lock) {
  if (!IMAGES[image]) {
    return sbom;
  }
  const component = componentOf(bundledOpenSsl(lock).version);
  const others = (sbom.components || []).filter((other) => {
    return other["bom-ref"] !== component["bom-ref"];
  });
  return { ...sbom, components: [...others, component] };
}

function main(args, { root = REPO_ROOT } = {}) {
  const [image, file] = args;
  if (args.length !== 2) {
    console.error(
      "Usage: node Scripts/Security/AddBundledOpenSsl.js <image> <CycloneDX SBOM>",
    );
    return 2;
  }
  const sbom = JSON.parse(fs.readFileSync(file, "utf8"));
  const lock = fs.readFileSync(path.join(root, LOCKFILE), "utf8");
  fs.writeFileSync(file, JSON.stringify(withBundledOpenSsl(sbom, image, lock)));
  return 0;
}

module.exports = {
  IMAGES,
  LOCKFILE,
  bundledOpenSsl,
  main,
  withBundledOpenSsl,
};

if (require.main === module) {
  process.exitCode = main(process.argv.slice(2));
}
