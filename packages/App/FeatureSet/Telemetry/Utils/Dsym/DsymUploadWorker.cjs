"use strict";

/*
 * A dSYM upload's thread (#12289): started for one upload by
 * DsymUploadThread.ts, which says why. It reads the upload it is handed -
 * the dSYMs as sent, or the CLI's symbol tables - as the request thread
 * read them before (DsymUploadReader.read): each binary's symbols, every
 * table written as OneUptime stores it. It answers once, and is ended.
 *
 *   in (workerData):
 *     { parts: [{ fieldname, originalname, bytes }] }
 *                                 bytes: the part's bytes, an ArrayBuffer
 *                                 handed over, or null
 *     { json: { symbolFiles } }   the CLI's binaries (jsonUploadOf)
 *   out:
 *     { ok: true, files }         each a StoredAppleSymbolFile
 *     { ok: false, error }        { badData, message }
 *
 * It runs at a lower priority than the request thread (nice 10, on Linux,
 * where a thread has a priority of its own): when the pod's CPU is short,
 * the requests it serves come first, and the reading waits.
 *
 * Plain CommonJS, as the App's other worker threads are: a worker thread
 * starts a fresh Node. What it requires is TypeScript, compiled to
 * JavaScript beside it in the image (Common/Server/Utils/TsNode/Precompile.js),
 * and read through ts-node where the App runs from its sources, which
 * DsymUploadThread hands it.
 */

const os = require("os");
const { parentPort, workerData } = require("worker_threads");

const READING_THREAD_NICE = 10;

if (process.platform === "linux") {
  try {
    // On Linux, this thread's own priority: the request thread's is untouched.
    os.setPriority(READING_THREAD_NICE);
  } catch {
    // Not allowed here: it reads at the request thread's priority.
  }
}

const DsymUploadReader = require("./DsymUploadReader").default;

// The upload as DsymUploadReader reads it: each part's bytes a Buffer again.
function uploadOf(data) {
  if (data && Array.isArray(data.parts)) {
    return {
      parts: data.parts.map((part) => {
        return {
          fieldname: part.fieldname,
          originalname: part.originalname,
          buffer: part.bytes ? Buffer.from(part.bytes) : undefined,
        };
      }),
    };
  }

  return { json: data ? data.json : undefined };
}

let answer;

try {
  answer = { ok: true, files: DsymUploadReader.read(uploadOf(workerData)) };
} catch (error) {
  answer = { ok: false, error: DsymUploadReader.describeError(error) };
}

parentPort.postMessage(answer);
