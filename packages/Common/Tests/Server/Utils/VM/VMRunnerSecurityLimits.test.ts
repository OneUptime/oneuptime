import { describe, expect, test } from "@jest/globals";
import VMRunner from "../../../../Server/Utils/VM/VMRunner";
import ReturnResult from "../../../../Types/IsolatedVM/ReturnResult";

describe("VMRunner host resource exhaustion guards", () => {
  test("rejects oversized and invalid crypto.randomBytes sizes without crashing host memory", async () => {
    const oversized: ReturnResult = await VMRunner.runCodeInSandbox({
      code: "return crypto.randomBytes(10000000).toString('hex');",
      options: {
        timeout: 5000,
      },
    });

    expect(oversized.scriptError?.message).toMatch(/randomBytes size/i);

    const negative: ReturnResult = await VMRunner.runCodeInSandbox({
      code: "return crypto.randomBytes(-1).toString('hex');",
      options: {
        timeout: 5000,
      },
    });

    expect(negative.scriptError?.message).toMatch(/randomBytes size/i);

    const small: ReturnResult = await VMRunner.runCodeInSandbox({
      code: "return crypto.randomBytes(16).toString('hex');",
      options: {
        timeout: 5000,
      },
    });

    expect(small.scriptError).toBeUndefined();
    expect(String(small.returnValue)).toMatch(/^[0-9a-f]{32}$/);
  });
});
