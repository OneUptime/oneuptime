import { describe, expect, jest, test } from "@jest/globals";
import VMHttpBridge from "../../../../Server/Utils/VM/VMHttpBridge";
import VMRunner from "../../../../Server/Utils/VM/VMRunner";
import ReturnResult from "../../../../Types/IsolatedVM/ReturnResult";

/*
 * A truthy validateStatus that is no function (#13960).
 *
 * axios calls whatever validateStatus it is given. On the host, that call
 * happened inside the response's listener, where its TypeError was never
 * caught, so a single script stopped the whole server. The sandbox now
 * refuses it before anything is sent: the shim throws the TypeError V8 would
 * throw, which is what the Rust sandbox's own test pins
 * (rust/crates/ou-sandbox/tests/axios.rs), and the host bridge refuses a call
 * that comes past the shim. A falsy validateStatus still accepts every status,
 * as axios reads it.
 *
 * Nothing here needs the network: each refusal comes before a socket opens.
 */

jest.setTimeout(60000);

const TRUTHY_VALUES: Array<string> = ["true", "1", "'yes'", "[]", "{}"];

describe("a sandbox script's validateStatus", () => {
  test.each(TRUTHY_VALUES)(
    "%s, being no function, is refused as the TypeError V8 throws, and the script goes on",
    async (truthy: string): Promise<void> => {
      const result: ReturnResult = await VMRunner.runCodeInSandbox({
        code: `
          try {
            await axios.get('https://api.example.com/', { validateStatus: ${truthy} });
            return 'sent';
          } catch (e) {
            return [e.name, e.message];
          }
        `,
        options: { timeout: 15000 },
      });

      expect(result.scriptError).toBeUndefined();
      expect(result.returnValue).toEqual([
        "TypeError",
        "validateStatus is not a function",
      ]);
    },
  );

  test.each(["get", "request"])(
    "the host bridge refuses it too, on a %s call that comes past the shim",
    async (method: string): Promise<void> => {
      const bridge: VMHttpBridge = new VMHttpBridge({});
      const config: string = JSON.stringify(
        method === "request"
          ? { url: "https://api.example.com/", validateStatus: true }
          : { validateStatus: true },
      );

      await expect(
        bridge.execute(
          {
            method,
            url: method === "request" ? "" : "https://api.example.com/",
            arg1: config,
          },
          new AbortController().signal,
        ),
      ).rejects.toThrow(new TypeError("validateStatus is not a function"));
    },
  );

  test.each(["null", "false", "0", "''"])(
    "%s, being falsy, is not refused: the request goes on to the address checks",
    async (falsy: string): Promise<void> => {
      const result: ReturnResult = await VMRunner.runCodeInSandbox({
        code: `
          try {
            await axios.get('http://169.254.169.254/latest/meta-data/', { validateStatus: ${falsy} });
            return 'sent';
          } catch (e) {
            return e.message;
          }
        `,
        options: { timeout: 15000 },
      });

      expect(result.returnValue).not.toMatch(/validateStatus/);
      expect(result.returnValue).toMatch(/is not allowed/);
    },
  );
});
