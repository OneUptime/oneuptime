"use strict";

/*
 * THE OPENAPI SPEC'S THREAD (#12168): builds what GET /api/openapi/spec
 * serves - the spec's JSON, gzipped, and its ETag - off the App's event loop.
 * Started by OpenAPISpecThread.ts, which says why and how long it lives.
 *
 * It lowers its own priority, loads OpenAPI as the App does (the compiled
 * JavaScript in an image; the TypeScript through ts-node, which
 * OpenAPISpecThread requires first, from the sources), says it is ready, and
 * then answers one message at a time:
 *
 *   in:  { id, groups }   groups: [] for the whole spec, or the ?group= keys
 *   out: { type: "built", id, gzip, etag, bytes }
 *        { type: "failed", id, message }
 *
 * OpenAPIUtil.buildOpenAPISpecResponse is the build the App ran on its event
 * loop before, so the document and its ETag are the same, byte for byte.
 *
 * Plain CommonJS on purpose: a worker thread starts a fresh Node, which
 * loads JavaScript, not the TypeScript the rest of the server is run as.
 */

const fs = require("fs");
const os = require("os");
const { parentPort } = require("worker_threads");

/*
 * Below the App's own threads: where cores are short, the kernel runs the
 * event loop first and this build when a core is free. Linux keeps a
 * priority for each thread, and /proc/thread-self names this one,
 * "<process id>/task/<thread id>"; the main thread's id is the process id,
 * and is never changed here. Elsewhere, or where it is refused, the build
 * runs at the App's own priority.
 */
function lowerThisThreadsPriority() {
  try {
    const [processId, , threadId] = fs
      .readlinkSync("/proc/thread-self")
      .split("/")
      .map(Number);

    if (
      processId === process.pid &&
      Number.isInteger(threadId) &&
      threadId > 0 &&
      threadId !== process.pid
    ) {
      os.setPriority(threadId, os.constants.priority.PRIORITY_LOW);
    }
  } catch {
    // Not Linux, or not allowed: the App's own priority.
  }
}

lowerThisThreadsPriority();

const OpenAPIUtil = require("./OpenAPI").default;

parentPort.on("message", (message) => {
  const id = message && message.id;

  try {
    const groups = Array.isArray(message && message.groups)
      ? message.groups
      : [];
    const response = OpenAPIUtil.buildOpenAPISpecResponse(groups);

    parentPort.postMessage({
      type: "built",
      id: id,
      gzip: response.gzip,
      etag: response.etag,
      bytes: response.bytes,
    });
  } catch (error) {
    parentPort.postMessage({
      type: "failed",
      id: id,
      message: error instanceof Error ? error.message : String(error),
    });
  }
});

parentPort.postMessage({ type: "ready" });
