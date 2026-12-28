/*
 * A FRONTEND'S FILES, COMPRESSED ONCE, WHEN THEY ARE BUILT (#12392).
 *
 * The ingress gzipped every script and stylesheet of a frontend on its way
 * to each browser, at level 5 (packages/Nginx/default.conf.template): the
 * same bytes, compressed again for every first visit.
 *
 * build() in esbuild-config.js now writes, beside each file of a production
 * build, its brotli (".br") and its gzip (".gz", level 9). The App's server
 * sends the one the browser accepts (Common/Server/Utils/PrecompressedFiles.ts)
 * and nginx passes an answer that is already compressed through as it is.
 *
 * Brotli at quality 11 is too slow to run per request, and costs nothing once
 * here. Measured on a status page's largest chunks (741,514 and 837,379
 * bytes): 83,567 and 58,739 bytes, against 106,343 and 84,230 at nginx's
 * gzip level 5 - 21% and 30% smaller. A file of LARGE_FILE_BYTES or more (the
 * Dashboard's translations, 7 to 12 MB each) gets quality 9: quality 11 took
 * 19 seconds for the largest, quality 9 under one, and is still 28% smaller
 * than gzip level 5 (1,881,808 bytes against 2,625,656). So does each part of
 * something that large the build names (largeFileParts): the shards a
 * language of the Dashboard loads area by area (#12408).
 *
 * What is compressed: every file of the build's folder, and the files copied
 * beside it (Tailwind's runtime), whose type compresses -
 * COMPRESSIBLE_EXTENSIONS, the server's list too - and which is at least
 * MINIMUM_BYTES long. An encoding is written only when it is smaller than the
 * file, and one a file no longer has is removed. Largest first, as many at a
 * time as zlib has threads.
 *
 * The images run it too, with --write below, over the files they copy rather
 * than build with build(): the shared vendor assets and mermaid's build, the
 * docs' own files, the sites' Tailwind stylesheets and the marketing site's
 * (#12519).
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const zlib = require("zlib");
const { promisify } = require("util");

const brotliCompress = promisify(zlib.brotliCompress);
const gzip = promisify(zlib.gzip);

// What compresses: text, and WebAssembly. Images and fonts already are.
const COMPRESSIBLE_EXTENSIONS = [
  ".js",
  ".mjs",
  ".css",
  ".json",
  ".map",
  ".svg",
  ".wasm",
  ".html",
  ".txt",
  ".xml",
  ".webmanifest",
];

// Under this, an encoding saves less than its response's headers weigh.
const MINIMUM_BYTES = 1024;

const BROTLI_QUALITY = zlib.constants.BROTLI_MAX_QUALITY;

// From here, BROTLI_QUALITY would take longer than the rest of the build.
const LARGE_FILE_BYTES = 4 * 1024 * 1024;
const LARGE_FILE_BROTLI_QUALITY = 9;

const GZIP_LEVEL = zlib.constants.Z_BEST_COMPRESSION;

/*
 * A part of something large is compressed as the whole would be: a language
 * the Dashboard loads area by area (#12408) is thousands of small files that
 * take as long as the language whole. The 2,630 of its 2,755 shards long
 * enough to compress took 51.5 seconds at BROTLI_QUALITY against 14.5 at
 * LARGE_FILE_BROTLI_QUALITY, for 9% fewer bytes, where a browser loads a
 * few of them at a time once.
 */
function brotliQualityFor(byteLength, isLargeFilePart) {
  return isLargeFilePart || byteLength >= LARGE_FILE_BYTES
    ? LARGE_FILE_BROTLI_QUALITY
    : BROTLI_QUALITY;
}

/*
 * The encodings written beside a file, in the order a server prefers them:
 * the name a browser's Accept-Encoding gives it, and the file's suffix.
 */
const ENCODINGS = [
  {
    encoding: "br",
    suffix: ".br",
    compress: (bytes, extension, isLargeFilePart) => {
      return brotliCompress(bytes, {
        params: {
          [zlib.constants.BROTLI_PARAM_QUALITY]: brotliQualityFor(
            bytes.length,
            isLargeFilePart,
          ),
          [zlib.constants.BROTLI_PARAM_MODE]:
            extension === ".wasm"
              ? zlib.constants.BROTLI_MODE_GENERIC
              : zlib.constants.BROTLI_MODE_TEXT,
          [zlib.constants.BROTLI_PARAM_SIZE_HINT]: bytes.length,
        },
      });
    },
  },
  {
    encoding: "gzip",
    suffix: ".gz",
    compress: (bytes) => {
      return gzip(bytes, { level: GZIP_LEVEL });
    },
  },
];

const ENCODED_SUFFIXES = ENCODINGS.map((encoding) => {
  return encoding.suffix;
});

function isCompressible(filePath) {
  return COMPRESSIBLE_EXTENSIONS.includes(path.extname(filePath).toLowerCase());
}

// Every file under `directory`, not the encodings written beside them.
function listFiles(directory) {
  if (!fs.existsSync(directory)) {
    return [];
  }

  const files = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const entryPath = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...listFiles(entryPath));
      continue;
    }

    if (
      entry.isFile() &&
      !ENCODED_SUFFIXES.includes(path.extname(entry.name).toLowerCase())
    ) {
      files.push(entryPath);
    }
  }

  return files;
}

/*
 * Writes `filePath`'s encodings beside it, those that are smaller than it,
 * and removes any other it had. What it weighs, as it is and as each.
 * options.isLargeFilePart: it is a part of something large (brotliQualityFor).
 */
async function precompressFile(filePath, options) {
  const bytes = fs.readFileSync(filePath);
  const extension = path.extname(filePath).toLowerCase();
  const isLargeFilePart = Boolean(options && options.isLargeFilePart);
  const sizes = { file: filePath, bytes: bytes.length };
  const shouldCompress =
    isCompressible(filePath) && bytes.length >= MINIMUM_BYTES;

  for (const { encoding, suffix, compress } of ENCODINGS) {
    const encodedPath = `${filePath}${suffix}`;
    const encoded = shouldCompress
      ? await compress(bytes, extension, isLargeFilePart)
      : null;

    if (encoded && encoded.length < bytes.length) {
      fs.writeFileSync(encodedPath, encoded);
      sizes[encoding] = encoded.length;
      continue;
    }

    fs.rmSync(encodedPath, { force: true });
  }

  return sizes;
}

/*
 * zlib compresses on libuv's thread pool: more at a time than it has threads
 * only queue there, holding their files in memory.
 */
function defaultConcurrency() {
  const threads = Number(process.env.UV_THREADPOOL_SIZE) || 4;
  const cores =
    typeof os.availableParallelism === "function"
      ? os.availableParallelism()
      : os.cpus().length;

  return Math.max(1, Math.min(threads, cores));
}

/*
 * Each of `filePaths` through precompressFile, largest first, `concurrency` at
 * a time; those of `largeFileParts` as parts of something large.
 */
async function precompressFiles(filePaths, options) {
  const concurrency = Math.max(
    1,
    (options && options.concurrency) || defaultConcurrency(),
  );
  const largeFileParts = new Set(
    ((options && options.largeFileParts) || []).map((file) => {
      return path.resolve(file);
    }),
  );
  const queue = filePaths
    .map((file) => {
      return { file, bytes: fs.statSync(file).size };
    })
    .sort((a, b) => {
      return b.bytes - a.bytes;
    })
    .map((entry) => {
      return entry.file;
    });
  const results = [];

  const work = async () => {
    while (queue.length > 0) {
      const file = queue.shift();

      results.push(
        await precompressFile(file, {
          isLargeFilePart: largeFileParts.has(path.resolve(file)),
        }),
      );
    }
  };

  await Promise.all(
    Array.from({ length: Math.min(concurrency, queue.length) }, work),
  );

  return results;
}

function kilobytes(bytes) {
  return `${(bytes / 1024).toFixed(1)} KiB`;
}

/*
 * The build in `outdir`, and `alsoFiles` (copied beside it), each with its
 * encodings; those of `largeFileParts` (any of them) as parts of something
 * large. What it compressed, and a line that says so.
 */
async function precompressBuild(options) {
  const startedAt = Date.now();
  const files = [
    ...listFiles(options.outdir),
    ...(options.alsoFiles || []).filter((file) => {
      return fs.existsSync(file);
    }),
  ];
  const results = await precompressFiles(files, options);
  const compressed = results.filter((result) => {
    return result.br !== undefined || result.gzip !== undefined;
  });
  const total = (key) => {
    return compressed.reduce((sum, result) => {
      return sum + (result[key] !== undefined ? result[key] : result.bytes);
    }, 0);
  };

  return {
    files: compressed.length,
    bytes: total("bytes"),
    brotliBytes: total("br"),
    gzipBytes: total("gzip"),
    milliseconds: Date.now() - startedAt,
    describe() {
      return `compressed ${this.files} files once: ${kilobytes(this.bytes)} as brotli ${kilobytes(this.brotliBytes)}, as gzip ${kilobytes(this.gzipBytes)}, in ${(this.milliseconds / 1000).toFixed(1)} s`;
    },
  };
}

// What every production build ships compressed, whatever else it holds.
const CHECKED_EXTENSIONS = [".js", ".mjs", ".css"];

/*
 * Each of `directories` (a production build's folder): the scripts and
 * stylesheets in it, of MINIMUM_BYTES or more, that a browser would be sent
 * as they are - those without a .br and a .gz at least as new as they are -
 * and how many it holds. The App image's build refuses to ship one
 * (packages/App/Dockerfile.tpl, with --check below).
 */
function findUncompressed(directories) {
  return directories.map((directory) => {
    const missing = [];
    let checked = 0;

    for (const file of listFiles(directory)) {
      const stats = fs.statSync(file);

      if (
        !CHECKED_EXTENSIONS.includes(path.extname(file).toLowerCase()) ||
        stats.size < MINIMUM_BYTES
      ) {
        continue;
      }

      checked++;

      for (const { suffix } of ENCODINGS) {
        const encodedPath = `${file}${suffix}`;

        if (
          !fs.existsSync(encodedPath) ||
          fs.statSync(encodedPath).mtimeMs < stats.mtimeMs
        ) {
          missing.push(encodedPath);
        }
      }
    }

    return { directory, checked, missing };
  });
}

/*
 * node esbuild-precompress.js --check <directory>...
 *
 * Fails, naming what is missing, unless each directory holds scripts and
 * every one of them, and every stylesheet, has its brotli and its gzip.
 */
function check(directories) {
  if (directories.length === 0) {
    console.error("Usage: node esbuild-precompress.js --check <directory>...");
    return 2;
  }

  let failed = false;

  for (const { directory, checked, missing } of findUncompressed(directories)) {
    if (checked === 0) {
      console.error(`❌ ${directory} holds no built scripts to check.`);
      failed = true;
      continue;
    }

    if (missing.length > 0) {
      console.error(
        `❌ ${directory}: ${missing.length} of the files the App sends in place of a built script or stylesheet are missing or older than it:\n  ${missing.slice(0, 20).join("\n  ")}`,
      );
      failed = true;
      continue;
    }

    console.log(
      `✅ ${directory}: each of ${checked} scripts and stylesheets has its brotli and its gzip.`,
    );
  }

  return failed ? 1 : 0;
}

/*
 * node esbuild-precompress.js --write <directory>...
 *
 * Writes the encodings of every file in each directory (precompressBuild),
 * for files an image copies rather than builds: the vendor assets, mermaid's
 * build, the docs' own files, the sites' Tailwind stylesheets (#12519).
 * Fails, rather than leave them to the ingress, where a directory is not
 * there or holds nothing to compress: a path that is wrong.
 */
async function write(directories) {
  if (directories.length === 0) {
    console.error("Usage: node esbuild-precompress.js --write <directory>...");
    return 2;
  }

  let failed = false;

  for (const directory of directories) {
    if (!fs.existsSync(directory)) {
      console.error(`❌ ${directory} is not there.`);
      failed = true;
      continue;
    }

    const result = await precompressBuild({ outdir: directory });

    if (result.files === 0) {
      console.error(`❌ ${directory} holds nothing to compress.`);
      failed = true;
      continue;
    }

    console.log(`✅ ${directory}: ${result.describe()}`);
  }

  return failed ? 1 : 0;
}

if (require.main === module) {
  const [flag, ...directories] = process.argv.slice(2);

  if (flag === "--write") {
    write(directories).then(
      (exitCode) => {
        process.exitCode = exitCode;
      },
      (error) => {
        console.error(error);
        process.exitCode = 1;
      },
    );
  } else {
    process.exitCode = flag === "--check" ? check(directories) : check([]);
  }
}

module.exports = {
  COMPRESSIBLE_EXTENSIONS,
  CHECKED_EXTENSIONS,
  MINIMUM_BYTES,
  BROTLI_QUALITY,
  LARGE_FILE_BYTES,
  LARGE_FILE_BROTLI_QUALITY,
  GZIP_LEVEL,
  ENCODINGS,
  brotliQualityFor,
  isCompressible,
  listFiles,
  precompressFile,
  precompressFiles,
  precompressBuild,
  findUncompressed,
  check,
  write,
};
