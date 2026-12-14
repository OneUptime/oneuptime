import { Buffer } from "buffer";

/*
 * Expose Node's Buffer polyfill on globalThis for browser bundles.
 *
 * File uploads (FilePicker, MarkdownEditor), JSON binary decoding
 * (JSONFunctions), and rrweb's session replay player read global `Buffer`
 * directly. TypeORM's browser shim previously installed this as a side effect.
 */
if (typeof globalThis.Buffer === "undefined") {
  globalThis.Buffer = Buffer;
}
