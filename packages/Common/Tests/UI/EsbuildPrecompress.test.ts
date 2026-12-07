import { afterAll, describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import crypto from "crypto";
import fs from "fs";
import os from "os";
import path from "path";
import zlib from "zlib";
import PrecompressedFiles from "../../Server/Utils/PrecompressedFiles";

/*
 * A frontend's production build writes, beside each of its files a browser
 * downloads, its brotli and its gzip (Common/UI/esbuild-precompress.js), so
 * the App sends those (Common/Server/Utils/PrecompressedFiles.ts) rather than
 * have the ingress compress the same bytes for every visitor (#12392).
 *
 * The module is the build's own plain JavaScript (esbuild-config.js requires
 * it), so it is required rather than imported, and run here as it is. build()
 * itself runs in a node subprocess, the way the frontends' builds run it
 * (esbuild refuses to load under Common's jsdom jest environment; see
 * EsbuildConfig.test.ts).
 */

interface Compressed {
  file: string;
  bytes: number;
  br?: number;
  gzip?: number;
}

interface PrecompressedBuild {
  files: number;
  bytes: number;
  brotliBytes: number;
  gzipBytes: number;
  describe: () => string;
}

interface EsbuildPrecompressModule {
  COMPRESSIBLE_EXTENSIONS: Array<string>;
  MINIMUM_BYTES: number;
  BROTLI_QUALITY: number;
  LARGE_FILE_BYTES: number;
  LARGE_FILE_BROTLI_QUALITY: number;
  ENCODINGS: Array<{ encoding: string; suffix: string }>;
  brotliQualityFor: (byteLength: number, isLargeFilePart?: boolean) => number;
  listFiles: (directory: string) => Array<string>;
  precompressFile: (filePath: string) => Promise<Compressed>;
  precompressFiles: (
    filePaths: Array<string>,
    options?: { concurrency?: number; largeFileParts?: Array<string> },
  ) => Promise<Array<Compressed>>;
  precompressBuild: (options: {
    outdir: string;
    alsoFiles?: Array<string>;
    concurrency?: number;
    largeFileParts?: Array<string>;
  }) => Promise<PrecompressedBuild>;
}

const COMMON_UI: string = path.resolve(__dirname, "..", "..", "UI");

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const EsbuildPrecompress: EsbuildPrecompressModule = require(
  path.join(COMMON_UI, "esbuild-precompress.js"),
) as EsbuildPrecompressModule;

const ESBUILD_CONFIG: string = path.join(COMMON_UI, "esbuild-config.js");

const TAILWIND_RUNTIME: string = path.resolve(
  __dirname,
  "..",
  "..",
  "Server",
  "Static",
  "Vendor",
  "tailwind",
  "tailwind-3.4.5.js",
);

const REPOSITORY_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

const temporaryRoots: Array<string> = [];

function makeTemporaryDirectory(): string {
  const directory: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-esbuild-precompress-"),
  );
  temporaryRoots.push(directory);
  return directory;
}

afterAll(() => {
  while (temporaryRoots.length > 0) {
    fs.rmSync(temporaryRoots.pop() as string, {
      recursive: true,
      force: true,
    });
  }
});

// Script, the way a bundle reads: long, and much of it repeated.
function script(name: string, words: number): string {
  const list: string = Array.from(
    { length: words },
    (_: unknown, index: number) => {
      return JSON.stringify(`${name}-label-${index % 97}`);
    },
  ).join(",");

  return `export const ${name} = [${list}];\n`;
}

function write(
  directory: string,
  relativePath: string,
  contents: string | Buffer,
): string {
  const filePath: string = path.join(directory, relativePath);
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, contents);
  return filePath;
}

// The names in `directory` and its folders, from it, sorted.
function namesIn(directory: string): Array<string> {
  const names: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      for (const name of namesIn(path.join(directory, entry.name))) {
        names.push(`${entry.name}/${name}`);
      }
      continue;
    }

    names.push(entry.name);
  }

  return names.sort();
}

function brotliOf(filePath: string): Buffer {
  return zlib.brotliDecompressSync(fs.readFileSync(`${filePath}.br`));
}

function gunzipOf(filePath: string): Buffer {
  return zlib.gunzipSync(fs.readFileSync(`${filePath}.gz`));
}

describe("precompressBuild", () => {
  test("writes a brotli and a gzip beside each file a browser downloads, each the file exactly", async () => {
    const outdir: string = path.join(
      makeTemporaryDirectory(),
      "public",
      "dist",
    );
    const files: Array<string> = [
      write(outdir, "Index.js", script("entry", 400)),
      write(outdir, "chunk-ABCDEFGH.js", script("chunk", 2000)),
      write(outdir, "tailwind-0123456789AB.css", `.a{color:red}`.repeat(200)),
      write(
        outdir,
        "nested/data-ABCDEFGH.json",
        JSON.stringify({ rows: script("rows", 300) }),
      ),
      write(
        outdir,
        "icons/logo.svg",
        `<svg xmlns="http://www.w3.org/2000/svg">${"<path d='M0 0h1v1z'/>".repeat(80)}</svg>`,
      ),
    ];

    const result: PrecompressedBuild =
      await EsbuildPrecompress.precompressBuild({ outdir });

    expect(namesIn(outdir)).toEqual(
      [
        "Index.js",
        "chunk-ABCDEFGH.js",
        "icons/logo.svg",
        "nested/data-ABCDEFGH.json",
        "tailwind-0123456789AB.css",
      ]
        .flatMap((name: string) => {
          return [name, `${name}.br`, `${name}.gz`];
        })
        .sort(),
    );

    for (const file of files) {
      const original: Buffer = fs.readFileSync(file);

      expect(brotliOf(file).equals(original)).toBe(true);
      expect(gunzipOf(file).equals(original)).toBe(true);
    }

    expect(result.files).toBe(5);
    expect(result.bytes).toBe(
      files.reduce((sum: number, file: string) => {
        return sum + fs.statSync(file).size;
      }, 0),
    );
    expect(result.brotliBytes).toBeLessThan(result.gzipBytes);
    expect(result.gzipBytes).toBeLessThan(result.bytes);
    expect(result.describe()).toMatch(
      /^compressed 5 files once: [0-9.]+ KiB as brotli [0-9.]+ KiB, as gzip [0-9.]+ KiB, in [0-9.]+ s$/,
    );
  });

  test("and beside the files copied next to the build, Tailwind's runtime", async () => {
    const root: string = makeTemporaryDirectory();
    const outdir: string = path.join(root, "public", "dist");
    const runtime: string = path.join(
      root,
      "public",
      "assets",
      "js",
      "tailwind-3.4.5.js",
    );

    write(outdir, "Index.js", script("entry", 400));
    fs.mkdirSync(path.dirname(runtime), { recursive: true });
    fs.copyFileSync(TAILWIND_RUNTIME, runtime);

    await EsbuildPrecompress.precompressBuild({
      outdir,
      alsoFiles: [
        runtime,
        path.join(root, "public", "assets", "js", "absent.js"),
      ],
    });

    const original: Buffer = fs.readFileSync(runtime);
    const gzipLevel5: number = zlib.gzipSync(original, { level: 5 }).length;
    const brotli: number = fs.statSync(`${runtime}.br`).size;

    expect(brotliOf(runtime).equals(original)).toBe(true);
    expect(gunzipOf(runtime).equals(original)).toBe(true);

    /*
     * What the ingress sent was gzip at level 5: the build's brotli is a
     * fifth smaller (103,642 bytes against 131,900 when measured).
     */
    expect(brotli).toBeLessThan(gzipLevel5 * 0.8);
    expect(fs.statSync(`${runtime}.gz`).size).toBeLessThan(gzipLevel5);
  });

  test("leaves alone what does not compress: small files, images and fonts, and bytes no encoding makes smaller", async () => {
    const outdir: string = path.join(makeTemporaryDirectory(), "dist");

    write(outdir, "small.js", "export const a = 1;\n");
    write(outdir, "logo.png", Buffer.alloc(4096, 7));
    write(outdir, "font.woff2", Buffer.alloc(4096, 7));
    write(outdir, "random.js", crypto.randomBytes(4096));

    const result: PrecompressedBuild =
      await EsbuildPrecompress.precompressBuild({ outdir });

    expect(namesIn(outdir)).toEqual([
      "font.woff2",
      "logo.png",
      "random.js",
      "small.js",
    ]);
    expect(result.files).toBe(0);
  });

  test("removes the encodings a file no longer has, and never compresses an encoding", async () => {
    const outdir: string = path.join(makeTemporaryDirectory(), "dist");
    const shrunk: string = write(outdir, "shrunk.js", script("shrunk", 400));
    const kept: string = write(outdir, "kept.js", script("kept", 400));

    await EsbuildPrecompress.precompressBuild({ outdir });

    // The file is now too small to compress: what was written for it goes.
    fs.writeFileSync(shrunk, "export {};\n");

    await EsbuildPrecompress.precompressBuild({ outdir });

    expect(namesIn(outdir)).toEqual([
      "kept.js",
      "kept.js.br",
      "kept.js.gz",
      "shrunk.js",
    ]);
    expect(brotliOf(kept).equals(fs.readFileSync(kept))).toBe(true);
  });

  test("compresses every file however many it works on at a time", async () => {
    const outdir: string = path.join(makeTemporaryDirectory(), "dist");
    const files: Array<string> = Array.from(
      { length: 9 },
      (_: unknown, index: number) => {
        return write(
          outdir,
          `chunk-${index}.js`,
          script(`chunk${index}`, 300 + index * 50),
        );
      },
    );

    for (const concurrency of [1, 4, 32]) {
      const results: Array<Compressed> =
        await EsbuildPrecompress.precompressFiles(files, {
          concurrency,
        });

      expect(
        results
          .map((result: Compressed) => {
            return result.file;
          })
          .sort(),
      ).toEqual([...files].sort());
    }

    for (const file of files) {
      expect(brotliOf(file).equals(fs.readFileSync(file))).toBe(true);
    }
  });
});

describe("how hard brotli works", () => {
  test("as hard as it can on every file a browser loads with a page, and at 9 on the Dashboard's translations", () => {
    expect(EsbuildPrecompress.BROTLI_QUALITY).toBe(
      zlib.constants.BROTLI_MAX_QUALITY,
    );
    expect(EsbuildPrecompress.brotliQualityFor(1024)).toBe(11);
    // The status page's largest chunk, and the Dashboard's routes.
    expect(EsbuildPrecompress.brotliQualityFor(837_379)).toBe(11);
    expect(EsbuildPrecompress.brotliQualityFor(1_106_748)).toBe(11);
    expect(
      EsbuildPrecompress.brotliQualityFor(
        EsbuildPrecompress.LARGE_FILE_BYTES - 1,
      ),
    ).toBe(11);
    // A translation, 7 to 12 MB: quality 11 took 19 s for the largest.
    expect(
      EsbuildPrecompress.brotliQualityFor(EsbuildPrecompress.LARGE_FILE_BYTES),
    ).toBe(9);
    expect(EsbuildPrecompress.brotliQualityFor(12_438_083)).toBe(9);
  });

  test("a large file is still written, and still the file exactly", async () => {
    const outdir: string = path.join(makeTemporaryDirectory(), "dist");
    const large: string = write(
      outdir,
      "hi-ABCDEFGH.js",
      script(
        "translations",
        Math.ceil(EsbuildPrecompress.LARGE_FILE_BYTES / 20),
      ),
    );

    expect(fs.statSync(large).size).toBeGreaterThanOrEqual(
      EsbuildPrecompress.LARGE_FILE_BYTES,
    );

    await EsbuildPrecompress.precompressBuild({ outdir });

    expect(brotliOf(large).equals(fs.readFileSync(large))).toBe(true);
    expect(gunzipOf(large).equals(fs.readFileSync(large))).toBe(true);
  });

  test("at 9 on each part of something large the build names, whatever its size: a language's shards (#12408)", async () => {
    const outdir: string = path.join(makeTemporaryDirectory(), "dist");
    const contents: Buffer = Buffer.from(script("words", 4000));
    const part: string = write(outdir, "de.LogsRoutes-ABCDEFGH.js", contents);
    const page: string = write(outdir, "Index-ABCDEFGH.js", contents);
    const atQuality: (quality: number) => Buffer = (
      quality: number,
    ): Buffer => {
      return zlib.brotliCompressSync(contents, {
        params: {
          [zlib.constants.BROTLI_PARAM_QUALITY]: quality,
          [zlib.constants.BROTLI_PARAM_MODE]: zlib.constants.BROTLI_MODE_TEXT,
          [zlib.constants.BROTLI_PARAM_SIZE_HINT]: contents.length,
        },
      });
    };

    expect(contents.length).toBeLessThan(EsbuildPrecompress.LARGE_FILE_BYTES);
    expect(EsbuildPrecompress.brotliQualityFor(contents.length, true)).toBe(9);
    expect(EsbuildPrecompress.brotliQualityFor(contents.length, false)).toBe(
      11,
    );
    // Two qualities this text tells apart.
    expect(atQuality(9).equals(atQuality(11))).toBe(false);

    // Named as a metafile names it, from the working directory.
    await EsbuildPrecompress.precompressBuild({
      outdir,
      largeFileParts: [path.relative(process.cwd(), part)],
    });

    expect(fs.readFileSync(`${part}.br`).equals(atQuality(9))).toBe(true);
    expect(fs.readFileSync(`${page}.br`).equals(atQuality(11))).toBe(true);
    expect(brotliOf(part).equals(contents)).toBe(true);
    expect(gunzipOf(part).equals(contents)).toBe(true);
    // Its gzip is the gzip any file gets.
    expect(
      fs.readFileSync(`${part}.gz`).equals(fs.readFileSync(`${page}.gz`)),
    ).toBe(true);
  });
});

describe("the build and the server", () => {
  test("the server looks for encodings of exactly the files the build compresses, under the same names", () => {
    expect([...PrecompressedFiles.COMPRESSIBLE_EXTENSIONS]).toEqual(
      EsbuildPrecompress.COMPRESSIBLE_EXTENSIONS,
    );
    expect(
      PrecompressedFiles.ENCODINGS.map(
        (encoding: { encoding: string; suffix: string }) => {
          return { encoding: encoding.encoding, suffix: encoding.suffix };
        },
      ),
    ).toEqual(
      EsbuildPrecompress.ENCODINGS.map(
        (encoding: { encoding: string; suffix: string }) => {
          return { encoding: encoding.encoding, suffix: encoding.suffix };
        },
      ),
    );
  });
});

interface BuildRun {
  ok: boolean;
  output: string;
  dist: Array<string>;
  assets: Array<string>;
  outdir: string;
  assetsDirectory: string;
}

// The real build() of a frontend whose bundle is `entrySource`, with NODE_ENV as given.
function runBuild(nodeEnvironment: string, entrySource: string): BuildRun {
  const root: string = makeTemporaryDirectory();
  const entry: string = path.join(root, "src", "Index.ts");
  const outdir: string = path.join(root, "public", "dist");
  const assetsDirectory: string = path.join(root, "public", "assets", "js");

  write(path.dirname(entry), "Index.ts", entrySource);

  const buildScript: string = `
    const c = require(${JSON.stringify(ESBUILD_CONFIG)});

    const cfg = c.createConfig({
      serviceName: "StatusPage",
      publicPath: "/status-page/dist/",
      entryPoint: ${JSON.stringify(entry)},
      outdir: ${JSON.stringify(outdir)},
    });

    c.build(cfg, "StatusPage").then(function () {
      process.exit(0);
    });
  `;

  const environment: Record<string, string> = {};

  for (const key of Object.keys(process.env)) {
    const value: string | undefined = process.env[key];

    if (typeof value === "string") {
      environment[key] = value;
    }
  }

  delete environment["analyze"];
  environment["NODE_ENV"] = nodeEnvironment;

  const result: childProcess.SpawnSyncReturns<string> = childProcess.spawnSync(
    process.execPath,
    ["-e", buildScript],
    { cwd: REPOSITORY_ROOT, encoding: "utf8", env: environment },
  );

  return {
    ok: result.status === 0,
    output: `${result.stdout}${result.stderr}`,
    dist: fs.existsSync(outdir) ? namesIn(outdir) : [],
    assets: fs.existsSync(assetsDirectory) ? namesIn(assetsDirectory) : [],
    outdir,
    assetsDirectory,
  };
}

// An entry whose bundle is well over MINIMUM_BYTES, minified or not.
const ENTRY: string = `${script("labels", 1500)}(globalThis as any).labels = labels;\n`;

describe("build()", () => {
  test("a production build ships each file with its brotli and its gzip, Tailwind's runtime too", () => {
    const run: BuildRun = runBuild("production", ENTRY);

    expect([run.ok, run.output.includes("build completed")]).toEqual([
      true,
      true,
    ]);
    expect(run.output).toMatch(/StatusPage compressed 3 files once: /);

    /*
     * The entry, named for its content (#12411), as build.json names it;
     * build.json is written last, after the files it names, and is not
     * worth compressing.
     */
    const entry: unknown = (
      JSON.parse(
        fs.readFileSync(path.join(run.outdir, "build.json"), "utf8"),
      ) as Record<string, unknown>
    )["entry"];

    expect(entry).toMatch(/^Index-[A-Z0-9]{8,}\.js$/);
    expect(run.dist).toEqual([
      entry,
      `${entry}.br`,
      `${entry}.gz`,
      "build.json",
    ]);
    expect(run.assets).toEqual([
      "tailwind-3.4.5.js",
      "tailwind-3.4.5.js.br",
      "tailwind-3.4.5.js.gz",
      "tailwind-reading-direction.js",
      "tailwind-reading-direction.js.br",
      "tailwind-reading-direction.js.gz",
    ]);

    for (const file of [
      path.join(run.outdir, entry as string),
      path.join(run.assetsDirectory, "tailwind-3.4.5.js"),
      path.join(run.assetsDirectory, "tailwind-reading-direction.js"),
    ]) {
      expect(brotliOf(file).equals(fs.readFileSync(file))).toBe(true);
      expect(gunzipOf(file).equals(fs.readFileSync(file))).toBe(true);
    }
  });

  test("a development build writes none: what it is served is never compressed for long", () => {
    const run: BuildRun = runBuild("development", ENTRY);

    expect([run.ok, run.output.includes("build completed")]).toEqual([
      true,
      true,
    ]);
    expect(run.output).not.toMatch(/compressed .* files once/);
    // Its entry keeps its name, Index.js, which is asked for again on every load.
    expect(run.dist).toEqual(["Index.js", "build.json"]);
    expect(run.assets).toEqual([
      "tailwind-3.4.5.js",
      "tailwind-reading-direction.js",
    ]);
  });
});

interface CheckRun {
  status: number;
  output: string;
}

// `node esbuild-precompress.js --check <directories>`, as the App image's build runs it.
function runCheck(...directories: Array<string>): CheckRun {
  const result: childProcess.SpawnSyncReturns<string> = childProcess.spawnSync(
    process.execPath,
    [path.join(COMMON_UI, "esbuild-precompress.js"), "--check", ...directories],
    { encoding: "utf8" },
  );

  return {
    status: result.status ?? -1,
    output: `${result.stdout}${result.stderr}`,
  };
}

describe("the App image's check (--check)", () => {
  test("passes a production build's folders, as precompressBuild left them", async () => {
    const root: string = makeTemporaryDirectory();
    const dashboard: string = path.join(root, "Dashboard", "public", "dist");
    const statusPage: string = path.join(root, "StatusPage", "public", "dist");

    write(dashboard, "Index.js", script("entry", 400));
    write(dashboard, "chunk-ABCDEFGH.js", script("chunk", 900));
    write(dashboard, "tailwind-0123456789AB.css", ".a{color:red}".repeat(200));
    // Too small to compress, and a file of another type: not asked for.
    write(dashboard, "chunk-SMALL123.js", "export {};\n");
    write(dashboard, "build.json", JSON.stringify({ buildId: "1" }));
    write(statusPage, "Index.js", script("status", 400));

    await EsbuildPrecompress.precompressBuild({ outdir: dashboard });
    await EsbuildPrecompress.precompressBuild({ outdir: statusPage });

    const run: CheckRun = runCheck(dashboard, statusPage);

    expect(run.status).toBe(0);
    expect(run.output).toContain(
      `${dashboard}: each of 3 scripts and stylesheets has its brotli and its gzip.`,
    );
    expect(run.output).toContain(
      `${statusPage}: each of 1 scripts and stylesheets has its brotli and its gzip.`,
    );
  });

  test("fails a folder with a script that would be sent as it is, naming what is missing", async () => {
    const dist: string = path.join(makeTemporaryDirectory(), "dist");

    write(dist, "Index.js", script("entry", 400));
    await EsbuildPrecompress.precompressBuild({ outdir: dist });

    // Written after the build compressed its folder: none of its own.
    write(dist, "chunk-LATE1234.js", script("late", 400));

    const run: CheckRun = runCheck(dist);

    expect(run.status).toBe(1);
    expect(run.output).toContain(path.join(dist, "chunk-LATE1234.js.br"));
    expect(run.output).toContain(path.join(dist, "chunk-LATE1234.js.gz"));
    expect(run.output).not.toContain(path.join(dist, "Index.js.br"));
  });

  test("fails a script rebuilt since its encodings were written", async () => {
    const dist: string = path.join(makeTemporaryDirectory(), "dist");
    const entry: string = write(dist, "Index.js", script("entry", 400));

    await EsbuildPrecompress.precompressBuild({ outdir: dist });

    const earlier: Date = new Date(Date.now() - 60_000);
    fs.utimesSync(`${entry}.br`, earlier, earlier);

    const run: CheckRun = runCheck(dist);

    expect(run.status).toBe(1);
    expect(run.output).toContain(`${entry}.br`);
    expect(run.output).not.toContain(`${entry}.gz`);
  });

  test("fails a folder with no built scripts in it, or none at all", () => {
    const empty: string = path.join(makeTemporaryDirectory(), "dist");
    fs.mkdirSync(empty, { recursive: true });

    for (const directory of [empty, path.join(empty, "absent")]) {
      const run: CheckRun = runCheck(directory);

      expect(run.status).toBe(1);
      expect(run.output).toContain(
        `${directory} holds no built scripts to check.`,
      );
    }
  });

  test("says how to run it when it is given no folder", () => {
    const run: CheckRun = runCheck();

    expect(run.status).toBe(2);
    expect(run.output).toContain(
      "Usage: node esbuild-precompress.js --check <directory>...",
    );
  });
});

// `node esbuild-precompress.js --write <directories>`, as the images run it.
function runWrite(...directories: Array<string>): CheckRun {
  const result: childProcess.SpawnSyncReturns<string> = childProcess.spawnSync(
    process.execPath,
    [path.join(COMMON_UI, "esbuild-precompress.js"), "--write", ...directories],
    { encoding: "utf8" },
  );

  return {
    status: result.status ?? -1,
    output: `${result.stdout}${result.stderr}`,
  };
}

/*
 * The files an image copies rather than builds - the vendor assets, mermaid's
 * build, the docs' own files, the sites' Tailwind stylesheets - compressed
 * once by the image (#12519).
 */
describe("an image's copied files (--write)", () => {
  test("gets the encodings of every file that compresses, in each folder, which --check then passes", () => {
    const root: string = makeTemporaryDirectory();
    const vendor: string = path.join(root, "Vendor");
    const mermaid: string = path.join(root, "mermaid-browser");
    const compressible: Array<string> = [
      write(vendor, "highlight/highlight.min.js", script("highlight", 600)),
      write(
        vendor,
        "highlight/styles/github-dark.min.css",
        ".hljs{color:red}".repeat(100),
      ),
      write(vendor, "brand/logo.svg", `<svg>${"<g/>".repeat(400)}</svg>`),
      write(mermaid, "mermaid.mjs", script("entry", 400)),
      write(mermaid, "chunks/flowDiagram-ABCDEFGH.mjs", script("flow", 900)),
    ];
    // A font is compressed already, and a file this small would grow.
    const asTheyAre: Array<string> = [
      write(
        vendor,
        "fonts/inter-latin.0123456789.woff2",
        Buffer.alloc(4096, 7),
      ),
      write(vendor, "highlight/languages/tiny.min.js", "hljs.tiny = 1;\n"),
    ];

    const run: CheckRun = runWrite(vendor, mermaid);

    expect(run.status).toBe(0);
    expect(run.output).toContain(`✅ ${vendor}: compressed 3 files once`);
    expect(run.output).toContain(`✅ ${mermaid}: compressed 2 files once`);

    for (const file of compressible) {
      for (const suffix of [".br", ".gz"]) {
        expect([file, suffix, fs.existsSync(`${file}${suffix}`)]).toEqual([
          file,
          suffix,
          true,
        ]);
      }
    }

    const entry: string = compressible[3] as string;

    expect(
      zlib
        .brotliDecompressSync(fs.readFileSync(`${entry}.br`))
        .equals(fs.readFileSync(entry)),
    ).toBe(true);

    for (const file of asTheyAre) {
      expect([file, fs.existsSync(`${file}.br`)]).toEqual([file, false]);
      expect([file, fs.existsSync(`${file}.gz`)]).toEqual([file, false]);
    }

    // mermaid's .mjs modules are checked as scripts are.
    const check: CheckRun = runCheck(vendor, mermaid);

    expect(check.status).toBe(0);
    expect(check.output).toContain(
      `${mermaid}: each of 2 scripts and stylesheets has its brotli and its gzip.`,
    );
  });

  test("fails a folder that is not there, or holds nothing to compress, naming it", () => {
    const root: string = makeTemporaryDirectory();
    const fonts: string = path.join(root, "fonts");
    const absent: string = path.join(root, "absent");
    const docs: string = path.join(root, "Docs", "Static");

    write(fonts, "inter-latin.0123456789.woff2", Buffer.alloc(4096, 7));
    write(docs, "css/style.css", ".docs{color:red}".repeat(200));

    const run: CheckRun = runWrite(fonts, absent, docs);

    expect(run.status).toBe(1);
    expect(run.output).toContain(`❌ ${fonts} holds nothing to compress.`);
    expect(run.output).toContain(`❌ ${absent} is not there.`);
    // The folders that are right are still compressed.
    expect(run.output).toContain(`✅ ${docs}: compressed 1 files once`);
    expect(fs.existsSync(path.join(docs, "css", "style.css.br"))).toBe(true);
  });

  test("says how to run it when it is given no folder", () => {
    const run: CheckRun = runWrite();

    expect(run.status).toBe(2);
    expect(run.output).toContain(
      "Usage: node esbuild-precompress.js --write <directory>...",
    );
  });
});
