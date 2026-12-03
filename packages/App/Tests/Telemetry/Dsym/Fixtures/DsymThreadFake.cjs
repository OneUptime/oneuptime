"use strict";

/*
 * A dSYM upload's thread for DsymUploadThread's tests: it is handed an
 * upload as the real thread is (DsymUploadWorker.cjs), answers in its
 * messages, and does what the upload's first part is named - "slow:<ms>"
 * keeps the thread busy that long, as reading a large upload does; "hang"
 * never answers; "exit" ends the thread before it answers; "garbage"
 * answers what is no stored table - and otherwise answers at once. It
 * answers one binary that says what the thread was handed and when: the
 * part's name as its binary, the SHA-256 of its bytes as its symbols, their
 * length as its count, and the thread's id and when it started and ended as
 * its architecture.
 */

const crypto = require("crypto");
const { parentPort, threadId, workerData } = require("worker_threads");

const start = Date.now();
const part =
  workerData && Array.isArray(workerData.parts)
    ? workerData.parts[0]
    : undefined;
const name = part ? String(part.originalname) : "";
const bytes = part && part.bytes ? Buffer.from(part.bytes) : Buffer.alloc(0);
const slow = /^slow:(\d+)$/.exec(name);

function answer() {
  parentPort.postMessage({
    ok: true,
    files: [
      {
        debugId: "12289000-0000-4000-8000-000000000001",
        architecture: JSON.stringify({
          threadId: threadId,
          start: start,
          end: Date.now(),
        }),
        binaryName: name,
        symbols: crypto.createHash("sha256").update(bytes).digest("hex"),
        symbolCount: bytes.length,
      },
    ],
  });
}

if (name === "exit") {
  process.exit(3);
} else if (name === "hang") {
  // Alive, and silent: only the read's time limit ends it.
  setInterval(() => {}, 1000);
} else if (name === "garbage") {
  parentPort.postMessage({ ok: true, files: [{ debugId: 42 }] });
} else {
  if (slow) {
    const until = start + Number(slow[1]);

    while (Date.now() < until) {
      // Busy, as a read is: nothing else runs on this thread.
    }
  }

  answer();
}
