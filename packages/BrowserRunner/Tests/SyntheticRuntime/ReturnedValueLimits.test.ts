import { Browser, BrowserContext, Page, chromium } from "playwright";
import { SandboxExecutionResult } from "../../src/SyntheticRuntime/RpcProtocol";
import { isSyntheticMonitorWorkerExecution } from "../../src/SyntheticRuntime/SyntheticMonitorWorkerTypes";
import WorkerController from "../../src/SyntheticRuntime/WorkerController";
import launchRunnerBrowser from "./Fixtures/RunnerBrowser";

jest.setTimeout(120_000);

/*
 * Three places limit what a script returns: the sandbox, which the script
 * shares; the check's worker; and the supervisor, which every check shares.
 * What the sandbox lets a script return, the other two take. What it would not,
 * each of them refuses by itself.
 */

// The sandbox's limits (WorkerBootstrap).
const LEVELS_BELOW_THE_VALUE: number = 30;
const VALUES: number = 20_000;

const TOO_DEEP: string = "Return value nesting is too deep.";
const TOO_COMPLEX: string = "Return value is too complex.";

// The controller's private step that runs the script in the sandbox.
interface StartsWorker {
  startWorker: () => Promise<unknown>;
}

// `innermost`, in as many objects, each in the next.
function nested(innermost: unknown, objects: number): unknown {
  let value: unknown = innermost;

  for (let object: number = 0; object < objects; object++) {
    value = { inner: value };
  }

  return value;
}

// Whether the supervisor takes a run that returned this, as it arrives there.
function supervisorTakes(returnValue: unknown): boolean {
  return isSyntheticMonitorWorkerExecution(
    JSON.parse(
      JSON.stringify({
        returnValue,
        logMessages: [],
        capturedMetrics: [],
        screenshots: {},
      }),
    ),
  );
}

describe("the limits on what a script returns", () => {
  let browser: Browser;

  beforeAll(async () => {
    browser = await launchRunnerBrowser(chromium);
  });

  afterAll(async () => {
    await browser?.close();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function run(code: string): Promise<SandboxExecutionResult> {
    const browserContext: BrowserContext = await browser.newContext({
      viewport: { width: 100, height: 100 },
    });

    try {
      const page: Page = await browserContext.newPage();
      return await WorkerController.execute({
        browserContext,
        page,
        code,
        browserType: "Chromium",
        screenSizeType: "Desktop",
        args: {},
        timeoutInMs: 30_000,
      });
    } finally {
      await browserContext.close();
    }
  }

  // A run whose sandbox says the script returned `returnValue`.
  async function runReturning(
    returnValue: unknown,
  ): Promise<SandboxExecutionResult> {
    jest
      .spyOn(WorkerController as unknown as StartsWorker, "startWorker")
      .mockResolvedValue({
        returnValue,
        logMessages: [],
        capturedMetrics: [],
        screenshotAssignments: {},
      });
    return await run("return 1;");
  }

  test("let a script return as deep a value as the sandbox does, a buffer at the bottom", async () => {
    const script: (objects: number) => string = (objects: number): string => {
      return `
        let value = Buffer.from("deepest");
        for (let object = 0; object < ${objects}; object += 1) {
          value = { inner: value };
        }
        return value;
      `;
    };

    const deepest: SandboxExecutionResult = await run(
      script(LEVELS_BELOW_THE_VALUE),
    );
    expect(deepest.scriptError).toBeUndefined();
    expect(deepest.returnValue).toEqual(
      nested(
        {
          __oneuptimeBinary: true,
          base64: Buffer.from("deepest").toString("base64"),
        },
        LEVELS_BELOW_THE_VALUE,
      ),
    );
    expect(supervisorTakes(deepest.returnValue)).toBe(true);

    const deeper: SandboxExecutionResult = await run(
      script(LEVELS_BELOW_THE_VALUE + 1),
    );
    expect(deeper.scriptError).toBe(TOO_DEEP);
  });

  test("let a script return as many values as the sandbox does, each of them a screenshot", async () => {
    const script: (screenshots: number) => string = (
      screenshots: number,
    ): string => {
      return `
        const screenshot = await page.screenshot();
        return Array.from({ length: ${screenshots} }, () => screenshot);
      `;
    };

    // The array is a value too.
    const most: SandboxExecutionResult = await run(script(VALUES - 1));
    expect(most.scriptError).toBeUndefined();
    expect(most.returnValue).toHaveLength(VALUES - 1);
    expect(supervisorTakes(most.returnValue)).toBe(true);

    const more: SandboxExecutionResult = await run(script(VALUES));
    expect(more.scriptError).toBe(TOO_COMPLEX);
  });

  test.each([
    {
      label: "a value nested deeper",
      returnValue: nested([], LEVELS_BELOW_THE_VALUE + 1),
      refusal: TOO_DEEP,
    },
    {
      label: "a value nested much deeper, which no stack holds",
      returnValue: nested([], 100_000),
      refusal: TOO_DEEP,
    },
    {
      label: "many more values",
      returnValue: Array<number>(VALUES * 4).fill(1),
      refusal: TOO_COMPLEX,
    },
    {
      label: "a value that repeats one of many values",
      returnValue: Array<Array<number>>(VALUES).fill(
        Array<number>(100).fill(1),
      ),
      refusal: TOO_COMPLEX,
    },
  ])(
    "refuse $label in the worker and in the supervisor, whatever the sandbox let through",
    async ({
      returnValue,
      refusal,
    }: {
      returnValue: unknown;
      refusal: string;
    }) => {
      await expect(runReturning(returnValue)).rejects.toThrow(refusal);
      expect(supervisorTakes(returnValue)).toBe(false);
    },
  );

  test("leave what the sandbox let through as it is", async () => {
    const returnValue: unknown = { data: { total: 3, items: ["a", null] } };
    const result: SandboxExecutionResult = await runReturning(returnValue);

    expect(result.returnValue).toEqual(returnValue);
    expect(supervisorTakes(returnValue)).toBe(true);
  });
});
