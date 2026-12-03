import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import crypto from "crypto";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * AN IMPORTED IMAGE, AS THE FRONTENDS' BUILD SENDS IT (#12421).
 *
 * Common/UI/esbuild-config.js turned every imported image and font into a
 * base64 data: URL in the bundle, with a comment that called it a
 * development shortcut. OneUptime's wordmark, 20,773 bytes, was 7,317 bytes
 * of brotli in every sign-in page's and dashboard header's first load, and
 * it came down again with every deploy, inside a chunk named for its
 * content. A production build now writes an image of 1 KiB or more as a
 * file of its own, named for its content (dist/assets/<name>-<HASH>.svg),
 * which a browser keeps for a year, and the import is its address. A file
 * under 1 KiB, such as blank-profile.svg (622 bytes), stays a data: URL,
 * where a request would cost about what it saves. A development build
 * inlines every image: the E2E fixtures build in development mode, and
 * their servers answer every file under /dist/ as a script.
 *
 * Built here with the real createConfig, as each frontend builds, in a
 * child process: NODE_ENV decides the mode as it loads.
 */

const COMMON: string = path.resolve(__dirname, "..", "..");
const ESBUILD_CONFIG: string = path.join(COMMON, "UI", "esbuild-config.js");
const WORDMARK: string = path.join(
  COMMON,
  "UI",
  "Images",
  "logos",
  "OneUptimeSVG",
  "3-transparent.svg",
);
const MARK: string = path.join(
  COMMON,
  "UI",
  "Images",
  "logos",
  "OneUptimeSVG",
  "mark-transparent.svg",
);
const AVATAR: string = path.join(
  COMMON,
  "UI",
  "Images",
  "users",
  "blank-profile.svg",
);
const PUBLIC_PATH: string = "/dashboard/dist/";

// A file named for its content: esbuild's hash is eight capitals and digits.
const HASHED_ASSET: RegExp =
  /^assets\/([a-z0-9-]+)-([A-Z0-9]{8})\.([a-z0-9]+)$/;

// An SVG written into the bundle as base64, 1 KB or more of it.
const LARGE_SVG_DATA_URL: RegExp =
  /data:image\/svg\+xml;base64,[A-Za-z0-9+/=]{1024,}/;

interface BuiltFile {
  // Relative to the build's outdir, with forward slashes.
  name: string;
  sha256: string;
  bytes: number;
  text: string;
}

interface Build {
  files: Array<BuiltFile>;
  assetNames: string;
  limit: number;
}

let fixture: string = "";

const sha256: (contents: Buffer) => string = (contents: Buffer): string => {
  return crypto.createHash("sha256").update(contents).digest("hex");
};

// Bytes that do not compress, as a photograph's or a font's do not.
const noise: (bytes: number) => Buffer = (bytes: number): Buffer => {
  return crypto.randomBytes(bytes);
};

beforeAll(() => {
  fixture = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-asset-files-"));

  fs.writeFileSync(path.join(fixture, "photo.png"), noise(3000));
  fs.writeFileSync(path.join(fixture, "dot.png"), noise(300));
  fs.writeFileSync(path.join(fixture, "face.woff2"), noise(2048));
  // Exactly the limit: a file of 1 KiB is sent as a file.
  fs.writeFileSync(path.join(fixture, "edge.gif"), noise(1024));
  fs.writeFileSync(path.join(fixture, "under.gif"), noise(1023));

  /*
   * The mark is imported where nothing reads it, as the sign-in pages'
   * bundle imports ProductLogo's module without its getProductMarkSource.
   */
  fs.writeFileSync(
    path.join(fixture, "Unused.js"),
    `import Mark from ${JSON.stringify(MARK)};\nexport const UNUSED = { mark: Mark };\n`,
  );
  fs.writeFileSync(
    path.join(fixture, "Entry.js"),
    [
      `import Wordmark from ${JSON.stringify(WORDMARK)};`,
      `import Avatar from ${JSON.stringify(AVATAR)};`,
      'import Photo from "./photo.png";',
      'import Dot from "./dot.png";',
      'import Face from "./face.woff2";',
      'import Edge from "./edge.gif";',
      'import Under from "./under.gif";',
      'import { UNUSED } from "./Unused.js";',
      "globalThis.assets = { Wordmark, Avatar, Photo, Dot, Face, Edge, Under };",
      "",
    ].join("\n"),
  );
});

afterAll(() => {
  fs.rmSync(fixture, { recursive: true, force: true });
});

const build: (nodeEnv: string | null) => Build = (
  nodeEnv: string | null,
): Build => {
  const script: string = `
    const path = require("path");
    const crypto = require("crypto");
    const configModule = require(${JSON.stringify(ESBUILD_CONFIG)});
    const esbuild = require(require.resolve("esbuild", {
      paths: [path.dirname(${JSON.stringify(ESBUILD_CONFIG)})],
    }));
    const outdir = path.join(${JSON.stringify(fixture)}, "out");
    const config = configModule.createConfig({
      serviceName: "Dashboard",
      publicPath: ${JSON.stringify(PUBLIC_PATH)},
    });

    config.entryPoints = [path.join(${JSON.stringify(fixture)}, "Entry.js")];
    config.outdir = outdir;
    config.write = false;
    config.sourcemap = false;
    config.logLevel = "silent";

    esbuild.build(config).then((result) => {
      console.log(JSON.stringify({
        assetNames: config.assetNames,
        limit: configModule.INLINE_ASSET_LIMIT,
        files: result.outputFiles.map((file) => {
          const name = path.relative(outdir, file.path).split(path.sep).join("/");
          return {
            name: name,
            sha256: crypto.createHash("sha256").update(file.contents).digest("hex"),
            bytes: file.contents.length,
            text: name.endsWith(".js") ? file.text : "",
          };
        }),
      }));
    }).catch((error) => {
      console.error(error);
      process.exitCode = 1;
    });
  `;

  const environment: NodeJS.ProcessEnv = { ...process.env };
  delete environment["NODE_ENV"];

  if (nodeEnv !== null) {
    environment["NODE_ENV"] = nodeEnv;
  }

  return JSON.parse(
    childProcess.execFileSync(process.execPath, ["-e", script], {
      cwd: COMMON,
      env: environment,
      encoding: "utf8",
      timeout: 120000,
    }),
  ) as Build;
};

const entryOf: (built: Build) => string = (built: Build): string => {
  const entry: BuiltFile | undefined = built.files.find((file: BuiltFile) => {
    return file.name === "Entry.js";
  });

  expect(entry).toBeDefined();

  return entry!.text;
};

const assetsOf: (built: Build) => Array<BuiltFile> = (
  built: Build,
): Array<BuiltFile> => {
  return built.files.filter((file: BuiltFile) => {
    return file.name.startsWith("assets/");
  });
};

const dataUrlOf: (file: string, mimeType: string) => string = (
  file: string,
  mimeType: string,
): string => {
  return `data:${mimeType};base64,${fs.readFileSync(file).toString("base64")}`;
};

describe("a production build", () => {
  let built: Build;

  beforeAll(() => {
    built = build("production");
  });

  test("names an imported file for its content, under assets/", () => {
    expect(built.assetNames).toBe("assets/[name]-[hash]");

    const names: Array<string> = assetsOf(built).map((file: BuiltFile) => {
      return file.name;
    });

    expect(names.length).toBeGreaterThan(0);

    for (const name of names) {
      expect([name, HASHED_ASSET.test(name)]).toEqual([name, true]);
    }
  });

  test("writes OneUptime's wordmark as a file of its own, byte for byte, and the import is its address", () => {
    const wordmark: Array<BuiltFile> = assetsOf(built).filter(
      (file: BuiltFile) => {
        return HASHED_ASSET.exec(file.name)?.[1] === "3-transparent";
      },
    );

    expect(wordmark).toHaveLength(1);
    expect(wordmark[0]!.sha256).toBe(sha256(fs.readFileSync(WORDMARK)));
    expect(entryOf(built)).toContain(
      JSON.stringify(`${PUBLIC_PATH}${wordmark[0]!.name}`),
    );
    expect(entryOf(built)).not.toContain(dataUrlOf(WORDMARK, "image/svg+xml"));
  });

  test("writes an image or a font of 1 KiB or more as a file, whatever its kind", () => {
    const written: Array<string> = assetsOf(built)
      .map((file: BuiltFile) => {
        const parts: RegExpExecArray = HASHED_ASSET.exec(file.name)!;
        return `${parts[1]}.${parts[3]}`;
      })
      .sort();

    expect(built.limit).toBe(1024);
    expect(written).toEqual([
      "3-transparent.svg",
      "edge.gif",
      "face.woff2",
      "photo.png",
    ]);

    for (const name of ["photo.png", "face.woff2", "edge.gif"]) {
      const file: BuiltFile = assetsOf(built).find((asset: BuiltFile) => {
        const parts: RegExpExecArray = HASHED_ASSET.exec(asset.name)!;
        return `${parts[1]}.${parts[3]}` === name;
      })!;

      expect([name, file.sha256]).toEqual([
        name,
        sha256(fs.readFileSync(path.join(fixture, name))),
      ]);
      expect(entryOf(built)).toContain(
        JSON.stringify(`${PUBLIC_PATH}${file.name}`),
      );
    }
  });

  test("keeps a file under 1 KiB in the bundle, as the data: URL it always was", () => {
    expect(entryOf(built)).toContain(dataUrlOf(AVATAR, "image/svg+xml"));
    expect(entryOf(built)).toContain(
      dataUrlOf(path.join(fixture, "dot.png"), "image/png"),
    );
    expect(entryOf(built)).toContain(
      dataUrlOf(path.join(fixture, "under.gif"), "image/gif"),
    );
  });

  test("writes nothing for an image no code reads", () => {
    const names: Array<string> = built.files.map((file: BuiltFile) => {
      return file.name;
    });

    expect(
      names.filter((name: string) => {
        return name.includes("mark-transparent");
      }),
    ).toEqual([]);
    expect(entryOf(built)).not.toContain("mark-transparent");
  });

  test("leaves no SVG data: URL of 1 KB or more in the bundle", () => {
    for (const file of built.files) {
      expect([file.name, LARGE_SVG_DATA_URL.test(file.text)]).toEqual([
        file.name,
        false,
      ]);
    }
  });
});

describe("a development build", () => {
  test("inlines every image, as the E2E fixtures' servers need", () => {
    const built: Build = build(null);

    expect(assetsOf(built)).toEqual([]);
    expect(entryOf(built)).toContain(dataUrlOf(WORDMARK, "image/svg+xml"));
    expect(entryOf(built)).toContain(
      dataUrlOf(path.join(fixture, "photo.png"), "image/png"),
    );
    expect(entryOf(built)).toContain(
      dataUrlOf(path.join(fixture, "face.woff2"), "font/woff2"),
    );
  });
});

describe("the files the plugin loads", () => {
  interface Loaded {
    extensions: Array<string>;
    matched: Record<string, boolean>;
  }

  test("are every kind of image and font its table of types names, and nothing else", () => {
    /*
     * ASSET_FILTER is a pattern written out, and ASSET_EXTENSIONS the keys
     * of the table of types: a kind added to one and not the other would be
     * loaded as text, or loaded with no type.
     */
    const script: string = `
      const config = require(${JSON.stringify(ESBUILD_CONFIG)});
      const candidates = config.ASSET_EXTENSIONS.concat([
        "css", "scss", "js", "json", "ts", "tsx", "webp", "ico", "avif",
        "svgz", "woff3", "jpgx", "png.map",
      ]);
      const matched = {};
      for (const extension of candidates) {
        matched[extension] = config.ASSET_FILTER.test("/a/Images/b." + extension);
      }
      console.log(JSON.stringify({ extensions: config.ASSET_EXTENSIONS, matched: matched }));
    `;
    const loaded: Loaded = JSON.parse(
      childProcess.execFileSync(process.execPath, ["-e", script], {
        cwd: COMMON,
        encoding: "utf8",
        timeout: 60000,
      }),
    ) as Loaded;

    expect([...loaded.extensions].sort()).toEqual([
      "eot",
      "gif",
      "jpeg",
      "jpg",
      "otf",
      "png",
      "svg",
      "ttf",
      "woff",
      "woff2",
    ]);

    for (const [extension, matched] of Object.entries(loaded.matched)) {
      expect([extension, matched]).toEqual([
        extension,
        loaded.extensions.includes(extension),
      ]);
    }
  });
});
