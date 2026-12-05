import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE PROBE COMPRESSES NOTHING ON ITS EVENT LOOP (#12303).
 *
 * The probe runs, and times, every check it is handed on one event loop.
 * The VMware, XCP-ng and storage-array jobs gzip-compressed their up to
 * 48 MiB collections with zlib.gzipSync: about a second at a time with
 * nothing else run, every collection, and every check timed meanwhile
 * looked that much slower. Uploads are compressed by ProbeUploadBody, on
 * libuv's thread pool; this holds every probe source to it: no zlib call
 * that ends in Sync, compressing or not.
 */

const PROBE: string = path.resolve(__dirname, "..", "..");

const SYNC_ZLIB_CALL: RegExp =
  /\b(?:gzip|gunzip|deflate|inflate|deflateRaw|inflateRaw|unzip|brotliCompress|brotliDecompress|zstdCompress|zstdDecompress)Sync\s*\(/g;

function sourcesUnder(dir: string): Array<string> {
  const found: Array<string> = [];

  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const entryPath: string = path.join(dir, entry.name);

    if (entry.isDirectory()) {
      if (!["node_modules", "build", "Tests", "dist"].includes(entry.name)) {
        found.push(...sourcesUnder(entryPath));
      }
    } else if (entry.name.endsWith(".ts") && !entry.name.endsWith(".d.ts")) {
      found.push(entryPath);
    }
  }

  return found;
}

describe("the probe compresses nothing on its event loop", () => {
  const sources: Array<string> = sourcesUnder(PROBE);

  test("the scan reads the probe's sources: its jobs and its upload body among them", () => {
    const relative: Array<string> = sources.map((file: string): string => {
      return path.relative(PROBE, file).split(path.sep).join("/");
    });

    expect(relative).toEqual(
      expect.arrayContaining([
        "Jobs/VMware/FetchVMwareWork.ts",
        "Jobs/XcpNg/FetchXcpNgWork.ts",
        "Jobs/StorageArray/FetchStorageArrayWork.ts",
        "Jobs/OpenStack/FetchOpenStackWork.ts",
        "Utils/ProbeUploadBody.ts",
      ]),
    );
  });

  test("no source calls a zlib function that ends in Sync", () => {
    const calls: Array<string> = [];

    for (const file of sources) {
      const text: string = fs.readFileSync(file, "utf8");

      for (const match of text.matchAll(SYNC_ZLIB_CALL)) {
        const line: number = text.slice(0, match.index).split("\n").length;

        calls.push(`${path.relative(PROBE, file)}:${line}: ${match[0]}`);
      }
    }

    expect(calls).toEqual([]);
  });

  test("the four collection jobs send their reports through ProbeUploadBody, always compressed", () => {
    for (const job of [
      "Jobs/VMware/FetchVMwareWork.ts",
      "Jobs/XcpNg/FetchXcpNgWork.ts",
      "Jobs/StorageArray/FetchStorageArrayWork.ts",
      "Jobs/OpenStack/FetchOpenStackWork.ts",
    ]) {
      const text: string = fs
        .readFileSync(path.join(PROBE, job), "utf8")
        .replace(/\s+/g, " ");

      expect({
        job,
        encodesWithProbeUploadBody: text.includes("ProbeUploadBody.encode("),
        compressesAlways: text.includes("ProbeUploadCompression.Always"),
        importsZlib: text.includes('from "zlib"'),
      }).toEqual({
        job,
        encodesWithProbeUploadBody: true,
        compressesAlways: true,
        importsZlib: false,
      });
    }
  });
});
