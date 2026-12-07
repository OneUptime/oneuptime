"use strict";

/*
 * A compatible endpoint's translation thread (CompatibleTranslationPool
 * starts it): it undoes a request body's coding, translates it into OTLP
 * and stages each signal's export request (CompatibleTranslation), so the
 * App's request thread does none of it (#12278).
 *
 * Plain CommonJS, as the App's other worker threads are: a worker thread
 * starts a fresh Node. What it requires is TypeScript, compiled to
 * JavaScript beside it in the image (Common/Server/Utils/TsNode/Precompile.js),
 * and read through ts-node where the App runs from its sources - development
 * passes ts-node's hook on to its threads, and the pool hands it to the
 * thread anywhere else (tests, scripts).
 *
 * It runs at a lower priority than the request thread (nice 10, on Linux,
 * where a thread has a priority of its own): when the pod's CPU is short,
 * the requests it serves - the dashboard's API among them - come first, and
 * the translations wait, as the requests behind them used to.
 *
 * In, one message a request:
 *   { id, task, body }            body: the request's body as sent, an
 *                                 ArrayBuffer handed over (transferred)
 * Out:
 *   { type: "ready" }             once it can translate
 *   { id, ok: true, result }      a CompatibleTranslationResult, each staged
 *                                 signal's body an ArrayBuffer handed over
 *   { id, ok: false, error }      { name, message, statusCode, stack }
 */

const os = require("os");
const { parentPort } = require("worker_threads");
const CompatibleTranslation = require("./CompatibleTranslation").default;

const TRANSLATION_THREAD_NICE = 10;

if (process.platform === "linux") {
  try {
    // On Linux, a thread's own priority: the request thread's is untouched.
    os.setPriority(TRANSLATION_THREAD_NICE);
  } catch {
    // Not allowed here: it runs at the request thread's priority.
  }
}

// Memory of a Buffer's own to hand over: a slice of a larger one is copied.
function ownArrayBuffer(buffer) {
  if (
    buffer.byteOffset === 0 &&
    buffer.byteLength === buffer.buffer.byteLength
  ) {
    return buffer.buffer;
  }

  const copy = new Uint8Array(buffer.byteLength);
  copy.set(buffer);
  return copy.buffer;
}

parentPort.on("message", async (message) => {
  let result;

  try {
    result = await CompatibleTranslation.translate(
      message.task,
      Buffer.from(message.body),
    );
  } catch (error) {
    parentPort.postMessage({
      id: message.id,
      ok: false,
      error: CompatibleTranslation.describeError(error),
    });
    return;
  }

  const transfer = [];
  const signals = result.signals.map((signal) => {
    const body = ownArrayBuffer(signal.body);
    transfer.push(body);
    return { ...signal, body: body };
  });
  const reply = { id: message.id, ok: true, result: { ...result, signals } };

  try {
    parentPort.postMessage(reply, transfer);
  } catch {
    // Memory that may not be handed over (Node's own pools): copied instead.
    parentPort.postMessage(reply);
  }
});

parentPort.postMessage({ type: "ready" });
