/*
 * AN APP SERVER AS A PROCESS OF ITS OWN, FOR A TEST THAT NEEDS SEVERAL
 * (#11198).
 *
 * Started by a test with child_process.fork, this loads Common's TypeScript
 * the way the Common suites do - each file on its own, transpile-only
 * (packages/Common/jest.config.json, isolatedModules) - with esbuild, which
 * reads decorators the legacy way and assigns class fields as tsc does at
 * this target. Nothing reads the design-time types tsc's
 * emitDecoratorMetadata adds, which esbuild leaves out. `@jest/globals`, which
 * the test worlds import their spies from, is jest-mock's own
 * (JestGlobalsOutsideJest.js).
 *
 * Then it runs the module named by REPLICA_MODULE (a path from
 * packages/Common), which talks to the test over the IPC channel fork opens.
 *
 * EACH FILE IS TRANSFORMED ONCE FOR THE RUN (#11584). A server loads some
 * 6,300 of Common's TypeScript files, and esbuild's transformSync waits on
 * esbuild's own process for each one: two thirds of the 20 seconds a server
 * took to start. With REPLICA_TRANSFORM_CACHE naming a folder, a transform
 * is kept there under the hash of all it was made from - esbuild's version,
 * the options, the file's path and its text - so every server the run
 * starts after the first reads it back instead. A file that changes is
 * another hash, and so transformed again. Node's compile cache is kept in
 * the same folder (module.enableCompileCache), so a later server also skips
 * compiling what an earlier one compiled: about 4 seconds to start in all,
 * where it was 20. A server is often killed outright, so each one writes
 * what it compiled as soon as it has loaded, rather than as it exits.
 */

const Module = require("module");
const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
const esbuild = require("esbuild");

const COMMON_DIRECTORY = path.resolve(__dirname, "../../../..");

const TRANSFORM_OPTIONS = {
  format: "cjs",
  target: "es2020",
  sourcemap: "inline",
  tsconfigRaw: {
    compilerOptions: {
      experimentalDecorators: true,
      useDefineForClassFields: false,
      jsx: "react",
    },
  },
};

const TRANSFORM_CACHE = process.env["REPLICA_TRANSFORM_CACHE"] || null;

// Node 22.1 and later: what V8 compiled, kept beside the transforms.
const KEEPS_COMPILED =
  Boolean(TRANSFORM_CACHE) &&
  typeof Module.enableCompileCache === "function" &&
  typeof Module.flushCompileCache === "function";

if (KEEPS_COMPILED) {
  Module.enableCompileCache(path.join(TRANSFORM_CACHE, "compiled"));
}

// What esbuild makes of a file, from the run's cache when a server made it before.
function transform(source, options) {
  if (!TRANSFORM_CACHE) {
    return esbuild.transformSync(source, options).code;
  }

  const key = crypto
    .createHash("sha256")
    .update(`${esbuild.version}\0${JSON.stringify(options)}\0`)
    .update(source)
    .digest("hex");
  const kept = path.join(TRANSFORM_CACHE, `${key}.js`);

  try {
    return fs.readFileSync(kept, "utf8");
  } catch {
    // Not kept yet: this server is the first to load the file.
  }

  const { code } = esbuild.transformSync(source, options);

  /*
   * Written whole under another name, then renamed: a server starting
   * alongside reads either nothing or the whole transform, never part of one.
   */
  const writing = `${kept}.${process.pid}.${crypto.randomBytes(6).toString("hex")}`;

  try {
    fs.writeFileSync(writing, code);
    fs.renameSync(writing, kept);
  } catch {
    // Kept by no one: the next server transforms the file again.
    fs.rmSync(writing, { force: true });
  }

  return code;
}

for (const extension of [".ts", ".tsx"]) {
  Module._extensions[extension] = function (module, filename) {
    const source = fs.readFileSync(filename, "utf8");
    const code = transform(source, {
      ...TRANSFORM_OPTIONS,
      loader: extension === ".tsx" ? "tsx" : "ts",
      sourcefile: filename,
    });
    module._compile(code, filename);
  };
}

const resolveFilename = Module._resolveFilename;

Module._resolveFilename = function (request, ...rest) {
  if (request === "@jest/globals") {
    return path.join(__dirname, "JestGlobalsOutsideJest.js");
  }

  return resolveFilename.call(this, request, ...rest);
};

const replicaModule = process.env["REPLICA_MODULE"];

if (!replicaModule) {
  throw new Error("REPLICA_MODULE names the module this server runs.");
}

require(path.join(COMMON_DIRECTORY, replicaModule));

if (KEEPS_COMPILED) {
  Module.flushCompileCache();
}
