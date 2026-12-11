"use strict";

/**
 * The marketing site's image ships its scripts, stylesheets and drawings
 * with the brotli and the gzip written beside them once, when the image is
 * built (Common/UI/esbuild-precompress.js --write), and Home sends those to a
 * browser that takes them (Common/Server/Utils/PrecompressedFiles.ts), where
 * the ingress gzipped the same bytes again for every first visit (#12519):
 * the site's own Static/, the Tailwind stylesheet its build writes, and the
 * vendor assets, brand images and mermaid build every image shares.
 *
 * --write fails on a folder that is not there or holds nothing to compress,
 * so a path that is wrong stops the build. This suite holds the Dockerfile
 * to running it where each of those is complete, and the server to sending
 * what it wrote.
 */

const fs = require("fs");
const path = require("path");

const {
  render,
  parseStages,
  instructions,
} = require("./Utils/DockerfileTemplate");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

const DOCKERFILE = "packages/Home/Dockerfile.tpl";
const WRITE = "RUN node /usr/src/Common/UI/esbuild-precompress.js --write";

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

const stages = parseStages(
  render(read(DOCKERFILE), "production", {
    fileExists: (relativePath) => {
      return fs.existsSync(path.join(REPO_ROOT, relativePath));
    },
  }),
);

/*
 * Where the production image's files are made: the build stage, which the
 * image (the last stage, which the release ships) copies /usr/src out of.
 */
const build = stages.find((stage) => {
  return stage.name === "build";
});
const lines = build ? instructions(build.body) : [];
const image = instructions(stages[stages.length - 1].body);

// The folders a --write line names, sorted.
function writtenFolders(line) {
  return line.slice(WRITE.length).trim().split(" ").sort();
}

describe("the marketing site's image", () => {
  test("compresses the vendor assets, the brand images and mermaid's build right after mermaid is built", () => {
    const mermaid = lines.indexOf(
      "RUN node /usr/src/Common/Scripts/build-mermaid-browser.js",
    );

    expect(mermaid).toBeGreaterThan(-1);
    expect(lines[mermaid + 1].startsWith(WRITE)).toBe(true);
    expect(writtenFolders(lines[mermaid + 1])).toEqual([
      "/usr/src/Common/Server/Static/Brand",
      "/usr/src/Common/Server/Static/Vendor",
      "/usr/src/Common/build/mermaid-browser",
    ]);
  });

  test("compresses the site's own files and its stylesheet right after the stylesheet is built, in the site's folder", () => {
    const built = lines.findIndex((line) => {
      return line.endsWith(" npm run build:css -- --require-blog");
    });
    const workdir = lines.lastIndexOf("WORKDIR /usr/src/app", built);

    expect(built).toBeGreaterThan(-1);
    expect(lines[built + 1].startsWith(WRITE)).toBe(true);
    expect(writtenFolders(lines[built + 1])).toEqual([
      "Static",
      "build/tailwind",
    ]);
    // Static/ and build/ are the site's: /usr/src/app's.
    expect(workdir).toBeGreaterThan(-1);
  });

  test("ships what it wrote: the Rust image copies every precompressed directory out of the build stage, and nothing removes them", () => {
    const lastWrite = lines.reduce((last, line, index) => {
      return line.startsWith(WRITE) ? index : last;
    }, -1);
    const removals = lines
      .slice(lastWrite + 1)
      .flatMap((line) => {
        return line.split("&&").map((command) => {
          return command.trim();
        });
      })
      .filter((command) => {
        return command.startsWith("rm ");
      });

    expect(build).toBeDefined();
    expect(image).toEqual(
      expect.arrayContaining([
        "COPY --from=build --chown=1000:1000 /usr/src/app/Static /usr/src/app/Static",
        "COPY --from=build --chown=1000:1000 /usr/src/app/build/tailwind /usr/src/app/build/tailwind",
        "COPY --from=build --chown=1000:1000 /usr/src/Common/Server/Static/Vendor /usr/src/Common/Server/Static/Vendor",
        "COPY --from=build --chown=1000:1000 /usr/src/Common/Server/Static/Brand /usr/src/Common/Server/Static/Brand",
        "COPY --from=build --chown=1000:1000 /usr/src/Common/build/mermaid-browser /usr/src/Common/build/mermaid-browser",
      ]),
    );
    expect(lastWrite).toBeGreaterThan(-1);
    expect(removals).toEqual([]);
  });

  test("names the folders Home serves its files from", () => {
    expect(fs.existsSync(path.join(REPO_ROOT, "packages/Home/Static"))).toBe(
      true,
    );
    expect(read("packages/Home/Utils/TailwindStylesheet.ts")).toMatch(
      /TailwindStylesheetDirectory: string = path\.join\([\s\S]*?"build",\s*"tailwind",?\s*\)/,
    );
  });

  test("sends what the image compressed (both Rust production server and Node dev server)", () => {
    expect(read("rust/crates/ou-home/src/assets.rs")).toContain(
      "serve_precompressed_file(",
    );
    expect(read("packages/Home/Routes.ts")).toMatch(
      /PrecompressedFiles\.getStaticFilesHandler\(\{\s*root: StaticPath,/,
    );
    expect(read("packages/Home/Utils/TailwindStylesheet.ts")).toContain(
      "PrecompressedFiles.sendFile(",
    );
  });
});
