"use strict";

/**
 * Scripts/Security/AddBundledOpenSsl.js: the OpenSSL compiled into OneUptime's
 * own programs, in the SBOM of every image that has one of them.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");

const Bundled = require("../../Scripts/Security/AddBundledOpenSsl");
const {
  PRODUCT_IMAGES,
} = require("../../Scripts/Security/ImageVulnerabilities");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const LOCK = [
  "[[package]]",
  'name = "openssl-src"',
  'version = "400.0.3+4.0.4"',
  'source = "registry+https://github.com/rust-lang/crates.io-index"',
  "",
].join("\n");

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function sbomOf(components) {
  return { bomFormat: "CycloneDX", specVersion: "1.6", components };
}

const zlib = { type: "library", name: "zlib", version: "1.3.1" };

test("a Cargo.lock names OpenSSL's version after the +", () => {
  expect(Bundled.bundledOpenSsl(LOCK)).toEqual({ version: "4.0.4", line: 3 });
  // With Windows' line ends, after another package.
  const lines = ["[[package]]", 'name = "openssl"', 'version = "0.10.83"', ""];
  expect(
    Bundled.bundledOpenSsl([...lines, ...LOCK.split("\n")].join("\r\n")),
  ).toEqual({ version: "4.0.4", line: 7 });
});

test("one that does not name it is an error, not an SBOM without it", () => {
  const without = 'name = "openssl-src-rs"\nversion = "400.0.3+4.0.4"\n';
  const unknown = 'name = "openssl-src"\nversion = "400.0.3"\n';
  for (const lock of ["", without, unknown]) {
    expect(() => {
      return Bundled.withBundledOpenSsl(sbomOf([zlib]), "probe", lock);
    }).toThrow("rust/Cargo.lock does not say which OpenSSL openssl-src is.");
  }
});

test("it stands beside what syft found, once, by the CPE scanners know it by", () => {
  const once = Bundled.withBundledOpenSsl(sbomOf([zlib]), "probe", LOCK);
  const twice = Bundled.withBundledOpenSsl(once, "probe", LOCK);

  expect(once).toEqual({
    bomFormat: "CycloneDX",
    specVersion: "1.6",
    components: [
      zlib,
      expect.objectContaining({
        type: "library",
        name: "openssl",
        version: "4.0.4",
        cpe: "cpe:2.3:a:openssl:openssl:4.0.4:*:*:*:*:*:*:*",
        purl: "pkg:generic/openssl@4.0.4",
      }),
    ],
  });
  expect(twice).toEqual(once);
});

test("an image whose programs carry none keeps its SBOM as it is", () => {
  const sbom = sbomOf([zlib]);
  for (const image of ["agent", "docker-agent", "e2e"]) {
    expect(Bundled.withBundledOpenSsl(sbom, image, LOCK)).toBe(sbom);
  }
});

test("the command writes it into the file, and says how it is called", () => {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "bundled-openssl-"));
  const file = path.join(folder, "app.cdx.json");
  const said = jest.spyOn(console, "error").mockImplementation(() => {});
  try {
    fs.writeFileSync(file, JSON.stringify(sbomOf([zlib])));
    expect(Bundled.main(["app", file])).toBe(0);
    const { version } = Bundled.bundledOpenSsl(read("rust/Cargo.lock"));
    expect(JSON.parse(fs.readFileSync(file, "utf8")).components).toEqual([
      zlib,
      expect.objectContaining({ name: "openssl", version }),
    ]);

    expect(Bundled.main(["app"])).toBe(2);
    expect(said).toHaveBeenCalledWith(expect.stringContaining("Usage: "));
  } finally {
    said.mockRestore();
    fs.rmSync(folder, { recursive: true });
  }
});

/*
 * A new image with a program of rust/ has to say whether it carries OpenSSL.
 */
test("each image a release ships with a program of rust/ says whether it carries it", () => {
  const built = Object.keys(PRODUCT_IMAGES).filter((image) => {
    return /\bcargo build\b/.test(read(PRODUCT_IMAGES[image]));
  });

  expect(built.sort()).toEqual(Object.keys(Bundled.IMAGES).sort());
});

test("the Enterprise server is built with the same", () => {
  const { version } = Bundled.bundledOpenSsl(read("rust/Cargo.lock"));
  expect(Bundled.bundledOpenSsl(read("ee/Rust/Cargo.lock")).version).toBe(
    version,
  );
});

/*
 * Scripts/GHA/Tests/generate_sboms_test.sh holds the release's SBOMs to it.
 */
test("the Vulnerability gate's SBOMs get it after syft has written them", () => {
  const action = yaml.load(read(".github/actions/image-sbom/action.yml"));
  const command = action.runs.steps
    .map((step) => {
      return step.run || "";
    })
    .find((run) => {
      return run.includes("AddBundledOpenSsl.js");
    });

  expect(command).toMatch(
    /syft\}" "docker:\$\{IMAGE\}"[\s\S]+node Scripts\/Security\/AddBundledOpenSsl\.js \\\n\s+"\$\{NAME\}" "\$\{RUNNER_TEMP\}\/vulnerability-gate-sbom\/\$\{NAME\}\.cdx\.json"/,
  );
});
