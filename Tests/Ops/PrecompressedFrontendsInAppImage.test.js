"use strict";

/**
 * The App image ships each frontend's scripts and stylesheets with the
 * brotli and the gzip its production build wrote beside them, which the App
 * sends in their place (Common/Server/Utils/PrecompressedFiles.ts), so the
 * ingress no longer compresses the same bytes for every visitor (#12392).
 *
 * Common/UI/esbuild-config.js's build() writes them for a production build.
 * A frontend built some other way, or not for production, ships without
 * them, and the App quietly sends its files as they are. So the image's
 * build checks, after each build of the frontends - the Community build of
 * all of them, the Enterprise rebuild of two - that every script and
 * stylesheet has them (Common/UI/esbuild-precompress.js --check), and fails
 * if one does not. This suite holds the Dockerfile to that.
 */

const fs = require("fs");
const path = require("path");

const {
  render,
  parseStages,
  instructions,
} = require("./Utils/DockerfileTemplate");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

const DOCKERFILE = "packages/App/Dockerfile.tpl";
const CHECK = "RUN node /usr/src/Common/UI/esbuild-precompress.js --check";
const COMMON_BUILD = /require\("Common\/UI\/esbuild-config"\)/;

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

function instructionsOf(name) {
  const stage = stages.find((candidate) => {
    return candidate.name === name;
  });

  expect(stage).toBeDefined();

  return instructions(stage.body);
}

// The folders a check line names, sorted.
function checkedFolders(line) {
  return line.slice(CHECK.length).trim().split(" ").sort();
}

/*
 * The frontends `npm run build-frontends:prod` builds, each the FeatureSet
 * folder its script names, and whether its esbuild.config.js builds with
 * Common's build().
 */
function productionFrontends() {
  const scripts = JSON.parse(read("packages/App/package.json")).scripts;

  return scripts["build-frontends:prod"].split("&&").map((part) => {
    const script = /npm run (\S+)/.exec(part.trim())[1];
    const folder = /frontend-run\.sh (FeatureSet\/\S+) build/.exec(
      scripts[script],
    )[1];

    return {
      folder,
      commonBuild: COMMON_BUILD.test(
        read(`packages/App/${folder}/esbuild.config.js`),
      ),
    };
  });
}

const COMPRESSED_FRONTENDS = productionFrontends()
  .filter((frontend) => {
    return frontend.commonBuild;
  })
  .map((frontend) => {
    return frontend.folder;
  });

describe("the frontends the App image compresses", () => {
  test("are the five that serve pages: the browser recorder has a build of its own", () => {
    expect([...COMPRESSED_FRONTENDS].sort()).toEqual([
      "FeatureSet/Accounts",
      "FeatureSet/AdminDashboard",
      "FeatureSet/Dashboard",
      "FeatureSet/PublicDashboard",
      "FeatureSet/StatusPage",
    ]);

    expect(
      productionFrontends()
        .filter((frontend) => {
          return !frontend.commonBuild;
        })
        .map((frontend) => {
          return frontend.folder;
        }),
    ).toEqual(["FeatureSet/BrowserRecorder"]);
  });

  test("Common's build() compresses a production build, the check is the same module's", () => {
    const config = read("packages/Common/UI/esbuild-config.js");
    const precompress = read("packages/Common/UI/esbuild-precompress.js");

    expect(config).toContain('require("./esbuild-precompress")');
    expect(config).toMatch(
      /if \(process\.env\.NODE_ENV === "production"\) \{\s*const precompressed = await precompressBuild\(/,
    );
    expect(precompress).toContain('flag === "--check"');
  });
});

describe("the App image's build", () => {
  test("checks every frontend it built, right after building them", () => {
    const lines = instructionsOf("community-build");
    const built = lines.indexOf("RUN npm run build-frontends:prod");

    expect(built).toBeGreaterThan(-1);
    expect(lines[built + 1].startsWith(CHECK)).toBe(true);
    expect(checkedFolders(lines[built + 1])).toEqual(
      COMPRESSED_FRONTENDS.map((folder) => {
        return `${folder}/public/dist`;
      }).sort(),
    );
  });

  test("checks the two the Enterprise build rebuilds, after rebuilding them", () => {
    const lines = instructionsOf("enterprise-build");
    const rebuilt = lines.findIndex((line) => {
      return line.includes(
        "scripts/frontend-run.sh FeatureSet/Dashboard build",
      );
    });
    const rebuiltFolders = [
      ...lines[rebuilt].matchAll(/frontend-run\.sh (FeatureSet\/\S+) build/g),
    ].map((match) => {
      return `${match[1]}/public/dist`;
    });
    const checks = lines
      .map((line, index) => {
        return { line, index };
      })
      .filter((entry) => {
        return entry.line.startsWith(CHECK);
      });

    expect(rebuilt).toBeGreaterThan(-1);
    expect(rebuiltFolders.sort()).toEqual([
      "FeatureSet/AdminDashboard/public/dist",
      "FeatureSet/Dashboard/public/dist",
    ]);
    expect(checks).toHaveLength(1);
    expect(checks[0].index).toBeGreaterThan(rebuilt);
    expect(checkedFolders(checks[0].line)).toEqual(rebuiltFolders.sort());
  });
});

/*
 * The files the App serves that it copies rather than builds with Common's
 * build() - the shared vendor assets, the brand images, mermaid's build, the
 * docs' own files and the docs' and the API reference's Tailwind
 * stylesheets - are compressed by the image itself, with
 * esbuild-precompress.js --write, which fails on a folder that is not there
 * or holds nothing to compress (#12519).
 */
const WRITE = "RUN node /usr/src/Common/UI/esbuild-precompress.js --write";

// The folders a --write line names, sorted.
function writtenFolders(line) {
  return line.slice(WRITE.length).trim().split(" ").sort();
}

describe("the files the App image copies rather than builds", () => {
  test("the vendor assets, the brand images and mermaid's build are compressed right after mermaid is built", () => {
    const lines = instructionsOf("base");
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

  test("the docs' own files and the two Tailwind stylesheets are compressed right after the stylesheets are built", () => {
    const lines = instructionsOf("community-build");
    const built = lines.indexOf("RUN npm run build-docs-css");

    expect(built).toBeGreaterThan(-1);
    expect(lines[built + 1].startsWith(WRITE)).toBe(true);
    expect(writtenFolders(lines[built + 1])).toEqual([
      "FeatureSet/APIReference/build/tailwind",
      "FeatureSet/Docs/Static",
      "FeatureSet/Docs/build/tailwind",
    ]);
  });

  test("the session recorder's scripts are compressed right after the frontends' build is checked", () => {
    const lines = instructionsOf("community-build");
    const built = lines.indexOf("RUN npm run build-frontends:prod");

    expect(built).toBeGreaterThan(-1);
    expect(lines[built + 1].startsWith(CHECK)).toBe(true);
    expect(lines[built + 2].startsWith(WRITE)).toBe(true);
    expect(writtenFolders(lines[built + 2])).toEqual([
      "FeatureSet/BrowserRecorder/public/dist",
    ]);
    // Where the App finds the artifacts it sends.
    expect(read("packages/App/FeatureSet/BrowserRecorder/Manifest.ts")).toMatch(
      /DIST_DIRECTORY: string = nodePath\.(?:join|resolve)\([\s\S]*?"public",\s*"dist",?\s*\)/,
    );
    expect(
      read("packages/App/FeatureSet/Telemetry/API/SessionReplayIngest.ts"),
    ).toContain("await PrecompressedFiles.sendFile(");
  });

  test("each folder it compresses is one the App serves its files from", () => {
    const vendorAssets = read("packages/Common/Server/Utils/VendorAssets.ts");
    const docsTailwind = read("packages/App/Utils/DocsTailwind.ts");
    const mermaid = require(
      path.join(REPO_ROOT, "packages/Common/UI/esbuild-mermaid.js"),
    );

    // Common's folders, which every image copies to /usr/src/Common.
    for (const folder of ["Vendor", "Brand"]) {
      expect(
        fs.existsSync(
          path.join(REPO_ROOT, "packages/Common/Server/Static", folder),
        ),
      ).toBe(true);
      expect(vendorAssets).toContain(`"Static",\n  "${folder}",`);
    }

    expect(
      path.relative(
        path.join(REPO_ROOT, "packages/Common"),
        mermaid.MERMAID_BROWSER_BUILD_DIRECTORY,
      ),
    ).toBe(path.join("build", "mermaid-browser"));

    // The App's, from /usr/src/app.
    expect(
      fs.existsSync(
        path.join(REPO_ROOT, "packages/App/FeatureSet/Docs/Static"),
      ),
    ).toBe(true);
    expect(docsTailwind).toContain(
      'directory: path.join(DOCS, "build", "tailwind")',
    );
    expect(docsTailwind).toContain(
      'directory: path.join(REFERENCE, "build", "tailwind")',
    );
  });

  test("the folder handlers send what the image compressed", () => {
    expect(read("packages/App/FeatureSet/Docs/Index.ts")).toMatch(
      /app\.use\(\s*"\/docs\/static",\s*PrecompressedFiles\.getStaticFilesHandler\(/,
    );
    expect(read("packages/App/Utils/TailwindStylesheet.ts")).toContain(
      "PrecompressedFiles.sendFile(",
    );
    expect(
      read("packages/Common/Server/Utils/VendorAssets.ts").match(
        /PrecompressedFiles\.getHandler\(/g,
      ),
    ).toHaveLength(4);
  });
});
