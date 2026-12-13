import { describe, expect, jest, test } from "@jest/globals";
import crypto from "crypto";
import VMRunner from "../../../../Server/Utils/VM/VMRunner";
import ReturnResult from "../../../../Types/IsolatedVM/ReturnResult";

/*
 * Two of the sandbox's limits that were wrong (#13960):
 *
 *  - a hash's update() kept only its last chunk, so a hash fed in parts
 *    hashed the last part alone. Every chunk is now hashed, in turn, as
 *    Node's own Hash takes them;
 *  - the timer cap counted the run's own deadline timer, so a script held
 *    99 timers of its 100.
 *
 * Each answer here is the Rust sandbox's too
 * (rust/crates/ou-sandbox/tests/crypto.rs and vmrunner_limits.rs).
 */

jest.setTimeout(60000);

const TOO_MANY_TIMERS: string =
  "Exceeded maximum concurrent timers (100) in script execution.";

async function run(code: string): Promise<ReturnResult> {
  return VMRunner.runCodeInSandbox({ code, options: { timeout: 15000 } });
}

function sha256Hex(...chunks: Array<string>): string {
  const hash: crypto.Hash = crypto.createHash("sha256");
  for (const chunk of chunks) {
    hash.update(chunk);
  }
  return hash.digest("hex");
}

describe("a sandbox script's hash", () => {
  test("takes every chunk update() is given, as Node's own crypto does", async () => {
    const result: ReturnResult = await run(`
      return [
        crypto.createHash('sha256').update('a').update('b').digest('hex'),
        crypto.createHmac('sha256', 'k').update('a').update('b').digest('base64'),
        crypto.createHash('md5').update('hel').update('lo').digest('hex'),
        crypto.createHash('sha256').digest('hex'),
      ];
    `);

    expect(result.scriptError).toBeUndefined();
    expect(result.returnValue).toEqual([
      sha256Hex("a", "b"),
      crypto.createHmac("sha256", "k").update("a").update("b").digest("base64"),
      crypto.createHash("md5").update("hello").digest("hex"),
      sha256Hex(),
    ]);
  });

  test("hashes a pair of surrogates split across two chunks as each half alone", async () => {
    const result: ReturnResult = await run(`
      return crypto.createHash('sha256').update('\\uD83D').update('\\uDE00').digest('hex');
    `);

    expect(result.returnValue).toBe(sha256Hex("\uD83D", "\uDE00"));
    expect(result.returnValue).toBe(
      "52793f8dc1d85e409f8c88be99d8b31d58f676246340150f406289e04a11151e",
    );
    expect(result.returnValue).not.toBe(sha256Hex("😀"));
  });

  test("checks the size first, across every chunk, then the algorithm and key, then each chunk", async () => {
    const result: ReturnResult = await run(`
      const t = (f) => { try { return f(); } catch (e) { return 'E: ' + e.name + ': ' + e.message; } };
      const big = 'x'.repeat(6 * 1024 * 1024);
      return [
        t(() => crypto.createHash('sha256').update('a').update(12).update('b').digest('hex')),
        t(() => crypto.createHash('sha256').update(12).update('x'.repeat(11 * 1024 * 1024)).digest('hex')),
        t(() => crypto.createHash('sha256').update(big).update(big).digest('hex')),
        t(() => crypto.createHmac('sha256', 'k').update(big).update(big).digest('hex')),
        t(() => crypto.createHash('xyz').update(12).digest('hex')),
        t(() => crypto.createHmac('sha256', 5).update(12).digest('hex')),
      ];
    `);

    const tooBig: (kind: string) => string = (kind: string): string => {
      return `E: Error: crypto.${kind} input exceeds maximum allowed size (10485760 characters).`;
    };

    expect(result.scriptError).toBeUndefined();
    expect(result.returnValue).toEqual([
      'E: TypeError: The "data" argument must be of type string or an instance of Buffer, TypedArray, or DataView. Received type number (12)',
      tooBig("createHash"),
      tooBig("createHash"),
      tooBig("createHmac"),
      "E: Error: Digest method not supported",
      'E: TypeError: The "key" argument must be of type string or an instance of ArrayBuffer, Buffer, TypedArray, DataView, KeyObject, or CryptoKey. Received type number (5)',
    ]);
  });

  test("takes the bytes of a digest in no encoding Node knows, as chunks and as a key", async () => {
    const result: ReturnResult = await run(`
      const raw = crypto.createHash('sha256').update('a').digest('xyz');
      return [
        crypto.createHash('sha256').update(raw).update(raw).digest('hex'),
        crypto.createHmac('sha256', raw).update('a').digest('hex'),
      ];
    `);
    const raw: Buffer = crypto.createHash("sha256").update("a").digest();

    expect(result.scriptError).toBeUndefined();
    expect(result.returnValue).toEqual([
      crypto.createHash("sha256").update(raw).update(raw).digest("hex"),
      crypto.createHmac("sha256", raw).update("a").digest("hex"),
    ]);
    expect(result.returnValue).toEqual([
      "251a262291b87cb3c93a6ed71865da1f2c090c3d0196661a8f4a705b65836f71",
      "46be8be6d8c269e5f0a86cbef9c3cac1e989fcbaa40139347568d11602f1cf37",
    ]);
  });

  test("can be digested again, and fed more after a digest", async () => {
    const result: ReturnResult = await run(`
      const hash = crypto.createHash('sha256').update('a');
      const first = hash.digest('hex');
      hash.update('b');
      return [first, hash.digest('hex')];
    `);

    expect(result.returnValue).toEqual([sha256Hex("a"), sha256Hex("a", "b")]);
  });
});

describe("a sandbox script's timers", () => {
  test("a script holds a hundred: the run's own deadline is not one of them", async () => {
    /*
     * The sleep is the hundredth timer while the 99 are pending; then every
     * one is waited for, however long the polling of a hundred takes.
     */
    const result: ReturnResult = await run(`
      const fired = [];
      const all = [];
      for (let i = 0; i < 99; i++) {
        all.push(new Promise((resolve) => setTimeout(() => { fired.push(i); resolve(); }, 10)));
      }
      await sleep(10);
      await Promise.all(all);
      return fired.length;
    `);

    expect(result.scriptError).toBeUndefined();
    expect(result.returnValue).toBe(99);
  });

  test("the hundred-and-first is refused", async () => {
    const caught: ReturnResult = await run(`
      const fired = [];
      for (let i = 0; i < 100; i++) { setTimeout(() => fired.push(i), 10); }
      try { await sleep(100); } catch (e) { return [fired.length, e.name, e.message]; }
      return fired.length;
    `);

    expect(caught.returnValue).toEqual([0, "Error", TOO_MANY_TIMERS]);

    const uncaught: ReturnResult = await run(`
      for (let i = 0; i < 100; i++) { setTimeout(() => {}, 10); }
      await sleep(100);
      return 1;
    `);

    expect(uncaught.scriptError?.message).toBe(TOO_MANY_TIMERS);
  });
});
