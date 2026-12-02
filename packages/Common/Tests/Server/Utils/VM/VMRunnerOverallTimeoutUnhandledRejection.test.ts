import VMRunner from "../../../../Server/Utils/VM/VMRunner";
import ReturnResult from "../../../../Types/IsolatedVM/ReturnResult";
import { describe, expect, test } from "@jest/globals";

describe("VMRunner overallTimeout unhandledRejection regression", () => {
  test("does not leak unhandledRejection when overallTimeout wins and isolate.dispose() rejects resultPromise", async () => {
    const unhandledRejections: Array<unknown> = [];
    const onUnhandledRejection: (reason: unknown) => void = (
      reason: unknown,
    ): void => {
      unhandledRejections.push(reason);
    };

    process.on("unhandledRejection", onUnhandledRejection);

    try {
      /*
       * A script awaiting an unresolved promise does not trigger V8's CPU
       * isolate timeout, so overallTimeout (timeout + 5000ms) wins the race
       * and finally's isolate.dispose() causes resultPromise to reject
       * afterwards. Without resultPromise.catch(() => {}), Node emits an
       * unhandledRejection.
       */
      const result: ReturnResult = await VMRunner.runCodeInSandbox({
        code: "await new Promise(() => {});",
        options: {
          timeout: 50,
        },
      });

      expect(result.scriptError).toBeDefined();
      expect(result.scriptError?.message).toContain("timed out");

      // Give microtask / macrotask queues a chance to surface any leaked rejection.
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 100);
      });

      expect(unhandledRejections).toEqual([]);
    } finally {
      process.removeListener("unhandledRejection", onUnhandledRejection);
    }
  }, 20_000);
});
