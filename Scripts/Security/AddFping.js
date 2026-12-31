"use strict";

/**
 * Adds fping to the SBOM of the probe's image.
 *
 * rust/Dockerfile.probe builds it from its source, as Debian's hears no answer
 * in a probe without raw sockets (#16332). So it is no package of the image,
 * and syft does not list it.
 *
 *   node Scripts/Security/AddFping.js <image> <CycloneDX SBOM>
 *
 * <image> is the image's name in the release, such as probe. The SBOM of any
 * other image is left as it is.
 *
 * Scripts/Release/FpingPin.js says when a newer version is out.
 */

const fs = require("fs");
const path = require("path");

const IMAGE = "probe";
const DOCKERFILE = "rust/Dockerfile.probe";
const REPO_ROOT = path.resolve(__dirname, "..", "..");

/*
 * The version a Dockerfile pins. Its archive's SHA-256 is pinned beside it.
 */
function pinnedFping(dockerfile) {
  const version = /^ARG FPING_VERSION=(\d+(?:\.\d+)+)$/m.exec(dockerfile);
  if (!version || !/^ARG FPING_SHA256=[0-9a-f]{64}$/m.test(dockerfile)) {
    throw new Error(
      `${DOCKERFILE} does not pin fping to a version and its SHA-256.`,
    );
  }
  return version[1];
}

function componentOf(version) {
  return {
    "bom-ref": `pkg:generic/fping@${version}`,
    type: "application",
    name: "fping",
    version,
    description: "Built from its source for the probe's image.",
    licenses: [{ license: { id: "BSD-4.3TAHOE" } }],
    cpe: `cpe:2.3:a:fping:fping:${version}:*:*:*:*:*:*:*`,
    purl: `pkg:generic/fping@${version}`,
  };
}

/*
 * The SBOM with it, once however often it is added.
 */
function withFping(sbom, image, dockerfile) {
  if (image !== IMAGE) {
    return sbom;
  }
  const component = componentOf(pinnedFping(dockerfile));
  const others = (sbom.components || []).filter((other) => {
    return other["bom-ref"] !== component["bom-ref"];
  });
  return { ...sbom, components: [...others, component] };
}

function main(args, { root = REPO_ROOT } = {}) {
  const [image, file] = args;
  if (args.length !== 2) {
    console.error(
      "Usage: node Scripts/Security/AddFping.js <image> <CycloneDX SBOM>",
    );
    return 2;
  }
  const sbom = JSON.parse(fs.readFileSync(file, "utf8"));
  const dockerfile = fs.readFileSync(path.join(root, DOCKERFILE), "utf8");
  fs.writeFileSync(file, JSON.stringify(withFping(sbom, image, dockerfile)));
  return 0;
}

module.exports = { DOCKERFILE, IMAGE, main, pinnedFping, withFping };

if (require.main === module) {
  process.exitCode = main(process.argv.slice(2));
}
