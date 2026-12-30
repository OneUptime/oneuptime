"use strict";

/**
 * An image that a release ships has its distribution's newest packages each
 * time it is built, so a fix that Debian or Alpine publishes needs no change
 * of ours: running the release's workflow again brings it (#22177). The
 * Vulnerability gate says so to whoever has to clear it
 * (Scripts/Security/ImageVulnerabilities.js).
 *
 * An image on distroless has no apt to upgrade with, and Google builds
 * distroless again only now and then. Scripts/Docker/NewerDebianLibraries.sh
 * takes the libraries that Debian has newer from Debian. It runs here with
 * stand-ins for apt and dpkg, and every image that a release ships is held to
 * one of the ways.
 */

const { spawnSync } = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");

const {
  BUILD_TARGETS,
  PRODUCT_IMAGES,
} = require("../../Scripts/Security/ImageVulnerabilities");
const {
  ancestry,
  instructions,
  parseStages,
  render,
} = require("./Utils/DockerfileTemplate");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = "Scripts/Docker/NewerDebianLibraries.sh";
const RECORDS = "var/lib/dpkg/status.d";

/*
 * apt and dpkg, as far as the script uses them. $DEBIAN lists what Debian has,
 * "<package> <version>" a line, and a package is a file that says the same.
 */
const STAND_INS = {
  "apt-get": `case "$1" in
update) ;;
download) grep "^$3 " "$DEBIAN" > "$3_1_all.deb" ;;
*) exit 9 ;;
esac`,
  // show --no-all-versions <package>
  "apt-cache": `found="$(grep "^$3 " "$DEBIAN")" || { echo "E: No packages found" >&2; exit 100; }
echo "Package: \${found% *}"
echo "Version: \${found#* }"`,
  // --compare-versions <one> le <other>
  dpkg: `[ "$(printf '%s\\n%s\\n' "$2" "$4" | sort -V | head -n 1)" = "$2" ]`,
  // --extract <deb> <folder>, --field <deb>, --info <deb> md5sums
  "dpkg-deb": `read -r package version < "$2"
case "$1" in
--extract) mkdir -p "$3/usr/lib"; echo "$version" > "$3/usr/lib/$package.so" ;;
--field) echo "Package: $package"; echo "Version: $version" ;;
--info) echo "0123  usr/lib/$package.so" ;;
esac`,
};

function record(name, version) {
  return `Package: ${name}\nVersion: ${version}\n`;
}

/** Every file under a folder, by its path in it, with what it says. */
function filesIn(folder) {
  return Object.fromEntries(
    fs
      .readdirSync(folder, { recursive: true, withFileTypes: true })
      .filter((entry) => {
        return entry.isFile();
      })
      .map((entry) => {
        const file = path.join(entry.parentPath, entry.name);
        return [path.relative(folder, file), fs.readFileSync(file, "utf8")];
      }),
  );
}

describe(SCRIPT, () => {
  let work;

  beforeEach(() => {
    work = fs.mkdtempSync(path.join(os.tmpdir(), "newer-libraries-"));
  });

  afterEach(() => {
    fs.rmSync(work, { recursive: true, force: true });
  });

  /** Runs it for a distroless and a Debian with these packages: { name: version }. */
  function take({ distroless, debian }) {
    const programs = path.join(work, "bin");
    const records = path.join(work, "distroless");
    const downloads = path.join(work, "downloads");
    const folder = path.join(work, "taken");
    for (const directory of [programs, records, downloads]) {
      fs.mkdirSync(directory);
    }
    for (const [name, commands] of Object.entries(STAND_INS)) {
      fs.writeFileSync(path.join(programs, name), `#!/bin/sh\n${commands}\n`, {
        mode: 0o755,
      });
    }
    for (const [name, version] of Object.entries(distroless)) {
      fs.writeFileSync(path.join(records, name), record(name, version));
      fs.writeFileSync(path.join(records, `${name}.md5sums`), "");
    }
    fs.writeFileSync(
      path.join(work, "debian"),
      Object.entries(debian)
        .map(([name, version]) => {
          return `${name} ${version}\n`;
        })
        .join(""),
    );
    const result = spawnSync(
      "sh",
      [path.join(REPO_ROOT, SCRIPT), records, folder],
      {
        encoding: "utf8",
        env: {
          PATH: `${programs}${path.delimiter}${process.env.PATH}`,
          DEBIAN: path.join(work, "debian"),
          TMPDIR: downloads,
        },
      },
    );
    return { ...result, folder };
  }

  test("takes each library that Debian has newer, as the package it is, and no other", () => {
    const { status, stdout, folder } = take({
      distroless: {
        "gcc-14-base": "14.2.0-19",
        libc6: "2.41-12+deb13u6",
        libssl3t64: "3.5.9-1~deb13u1",
        tzdata: "2026e-0+deb13u1",
        zlib1g: "1:1.3.1-1",
      },
      debian: {
        "gcc-14-base": "14.2.0-19",
        libc6: "2.41-12+deb13u6",
        libssl3t64: "3.5.10-1~deb13u1",
        tzdata: "2026f-0+deb13u1",
        zlib1g: "1:1.3.1-1+deb13u1",
      },
    });

    expect(status).toBe(0);
    expect(stdout.trim().split("\n")).toEqual([
      "libssl3t64: 3.5.10-1~deb13u1 from Debian, as distroless has 3.5.9-1~deb13u1",
      "zlib1g: 1:1.3.1-1+deb13u1 from Debian, as distroless has 1:1.3.1-1",
    ]);
    expect(filesIn(folder)).toEqual({
      "usr/lib/libssl3t64.so": "3.5.10-1~deb13u1\n",
      [`${RECORDS}/libssl3t64`]: record("libssl3t64", "3.5.10-1~deb13u1"),
      [`${RECORDS}/libssl3t64.md5sums`]: "0123  usr/lib/libssl3t64.so\n",
      "usr/lib/zlib1g.so": "1:1.3.1-1+deb13u1\n",
      [`${RECORDS}/zlib1g`]: record("zlib1g", "1:1.3.1-1+deb13u1"),
      [`${RECORDS}/zlib1g.md5sums`]: "0123  usr/lib/zlib1g.so\n",
    });
  });

  test("takes nothing while distroless has what Debian has", () => {
    const packages = { "gcc-14-base": "14.2.0-19", libc6: "2.41-12+deb13u6" };
    const { status, stdout, folder } = take({
      distroless: packages,
      debian: packages,
    });

    expect({ status, stdout }).toEqual({ status: 0, stdout: "" });
    expect(filesIn(folder)).toEqual({});
  });

  test("fails on a library that Debian does not have, rather than leaving an old one", () => {
    const { status, stderr } = take({
      distroless: { "gcc-14-base": "14.2.0-19", libssl3t64: "3.5.9-1" },
      debian: { "gcc-14-base": "14.2.0-19", libssl3: "3.0.20-1" },
    });

    expect(status).toBe(1);
    expect(stderr).toContain(
      "libssl3t64: distroless has version '3.5.9-1' and Debian ''. Is this distroless's Debian?",
    );
  });
});

describe("an image that a release ships", () => {
  const UPGRADES = /^RUN (.* )?(apk upgrade --no-cache|apt-get upgrade -y)\b/;
  // Distroless's static image has files alone, and the collector's image the
  // collector alone.
  const NO_PACKAGES =
    /^(gcr\.io\/distroless\/static-|otel\/opentelemetry-collector-contrib:)/;
  const DISTROLESS = /^gcr\.io\/distroless\/(?!static-)\w+-debian(\d+)\b/;
  const DEBIAN_NAMES = { 13: "trixie" };

  /** A Dockerfile's stages, with the image an ARG names in place of the ARG. */
  function stagesOf(file) {
    const text = fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
    const dockerfile = file.endsWith(".tpl")
      ? render(text, "production", {
          fileExists: () => {
            return false;
          },
        })
      : text;
    const images = Object.fromEntries(
      [...dockerfile.matchAll(/^ARG (\w+)=(\S+)$/gm)].map(([, name, image]) => {
        return [`\${${name.toLowerCase()}}`, image];
      }),
    );
    return parseStages(dockerfile).map((stage) => {
      return {
        ...stage,
        from: images[stage.from] || stage.from,
        instructions: instructions(stage.body),
      };
    });
  }

  /** The stage that ships and those it is built on, its base last. */
  function shippedOf(stages, target) {
    const shipped = target
      ? stages.find(({ name }) => {
          return name === target;
        })
      : stages[stages.length - 1];
    return [shipped, ...ancestry(stages, shipped.from)];
  }

  /**
   * Whether it lays on its distroless what the script takes from the Debian
   * that this distroless is made of.
   */
  function takesNewerLibraries(stages, shipped) {
    const base = shipped[shipped.length - 1];
    const release = DISTROLESS.exec(base.from);
    return stages.some((stage) => {
      const run =
        /^RUN sh \/tmp\/NewerDebianLibraries\.sh \/distroless (\S+)/m.exec(
          stage.instructions.join("\n"),
        );
      return (
        release !== null &&
        run !== null &&
        stage.from ===
          `mirror.gcr.io/library/debian:${DEBIAN_NAMES[release[1]]}-slim` &&
        stage.instructions.includes(
          `COPY --from=${base.name} /var/lib/dpkg/status.d /distroless`,
        ) &&
        stage.instructions.includes(
          `COPY ./${SCRIPT} /tmp/NewerDebianLibraries.sh`,
        ) &&
        shipped.some((one) => {
          return one.instructions.includes(
            `COPY --from=${stage.name} ${run[1]}/ /`,
          );
        })
      );
    });
  }

  test.each(Object.entries(PRODUCT_IMAGES))(
    "%s is built with its distribution's newest packages, or has none",
    (name, file) => {
      const stages = stagesOf(file);
      const shipped = shippedOf(stages, BUILD_TARGETS[name]);
      const ways = {
        "upgrades its packages": shipped.some((stage) => {
          return stage.instructions.some((line) => {
            return UPGRADES.test(line);
          });
        }),
        "takes the newer libraries from Debian": takesNewerLibraries(
          stages,
          shipped,
        ),
        "has no packages": NO_PACKAGES.test(shipped[shipped.length - 1].from),
      };

      expect(
        Object.keys(ways).filter((way) => {
          return ways[way];
        }),
      ).toHaveLength(1);
    },
  );
});
