"use strict";

/*
 * Stands in for OpenAPISpecWorker.cjs in OpenAPISpecThread's tests: it
 * speaks the same messages, and does what the groups it is asked for say.
 *
 *   ["fail"]     answers that the build failed
 *   ["crash"]    ends its thread, with exit code 7
 *   ["throw"]    throws, which ends its thread with an error
 *   ["hang"]     never answers
 *   ["garbage"]  answers with what is not a build
 *   ["slow"]     answers after 300 ms
 *   anything else: a "document" of the groups and this thread's id, gzipped
 *
 * Asked for a build while another is not answered yet, it answers that it
 * was: OpenAPISpecThread sends one at a time.
 */

const zlib = require("zlib");
const { parentPort, threadId } = require("worker_threads");

let building = false;

function built(id, groups) {
  const json = Buffer.from(JSON.stringify({ groups, threadId }), "utf8");

  return {
    type: "built",
    id,
    gzip: zlib.gzipSync(json),
    etag: `W/"${threadId}-${groups.join(",")}"`,
    bytes: json.length,
  };
}

parentPort.on("message", (message) => {
  const id = message.id;
  const groups = message.groups;
  const asked = groups.join(",");

  if (building) {
    parentPort.postMessage({
      type: "failed",
      id,
      message: "asked for two builds at once",
    });
    return;
  }

  if (asked === "fail") {
    parentPort.postMessage({ type: "failed", id, message: "no such model" });
  } else if (asked === "crash") {
    process.exit(7);
  } else if (asked === "throw") {
    throw new Error("the thread threw");
  } else if (asked === "hang") {
    building = true;
  } else if (asked === "garbage") {
    parentPort.postMessage({ type: "built", id, gzip: "not gzip", etag: 1 });
  } else if (asked === "slow") {
    building = true;
    setTimeout(() => {
      building = false;
      parentPort.postMessage(built(id, groups));
    }, 300);
  } else {
    parentPort.postMessage(built(id, groups));
  }
});

parentPort.postMessage({ type: "ready" });
