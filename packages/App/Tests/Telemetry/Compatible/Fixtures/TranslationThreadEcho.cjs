"use strict";

/*
 * A translation thread for CompatibleTranslationPool's tests: it speaks the
 * real thread's messages (CompatibleTranslationWorker.cjs) and does what
 * its body says - "crash" ends the thread while it translates, "fail"
 * answers a translator's error, "busy:<ms>" keeps the thread busy that
 * long, as a long translation does - and answers each body as one staged
 * log signal of itself, saying in its eventId which thread translated it,
 * and when.
 */

const { parentPort, threadId } = require("worker_threads");

parentPort.on("message", (message) => {
  const body = Buffer.from(message.body);
  const text = body.toString("utf8");
  const start = Date.now();

  if (text === "crash") {
    process.exit(3);
  }

  if (text === "fail") {
    parentPort.postMessage({
      id: message.id,
      ok: false,
      error: {
        name: "LokiPushError",
        message:
          "A protobuf push must be snappy-compressed, as Loki's clients send it.",
        statusCode: 400,
      },
    });
    return;
  }

  const busy = /^busy:(\d+)/.exec(text);

  if (busy) {
    const until = start + Number(busy[1]);

    while (Date.now() < until) {
      // Busy, as a translation is: nothing else runs on this thread.
    }
  }

  const copy = new Uint8Array(body.length);
  copy.set(body);

  parentPort.postMessage(
    {
      id: message.id,
      ok: true,
      result: {
        signals: [
          {
            signal: "logs",
            body: copy.buffer,
            encoding: "none",
            jsonBytes: body.length,
            records: 1,
          },
        ],
        ingestBytes: body.length,
        eventId: JSON.stringify({
          threadId: threadId,
          start: start,
          end: Date.now(),
          kind: message.task.kind,
        }),
      },
    },
    [copy.buffer],
  );
});

parentPort.postMessage({ type: "ready" });
