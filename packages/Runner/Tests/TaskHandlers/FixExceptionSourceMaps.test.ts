import ExceptionPullRequestTaskHandler from "../../TaskHandlers/ExceptionPullRequestTaskHandler";
import FixExceptionTaskHandler from "../../TaskHandlers/FixExceptionTaskHandler";
import ImproveExceptionHandlingTaskHandler from "../../TaskHandlers/ImproveExceptionHandlingTaskHandler";
import WriteRegressionTestTaskHandler from "../../TaskHandlers/WriteRegressionTestTaskHandler";
import { ExceptionDetails } from "../../Utils/BackendAPI";

type PromptCapableHandler = {
  buildPrompt(
    exceptionDetails: ExceptionDetails,
    servicePathInRepository: string | null,
  ): string;
};

function makeDetails(
  overrides?: Partial<ExceptionDetails["exception"]>,
): ExceptionDetails {
  return {
    exception: {
      id: "exc-1",
      message: "Cannot read properties of undefined (reading 'owner')",
      stackTrace:
        "TypeError: Cannot read properties of undefined\n    at onSelect (src/greet.ts:6:17)",
      exceptionType: "TypeError",
      fingerprint: "fp-1",
      ...overrides,
    },
    service: {
      id: "svc-1",
      name: "storefront-web",
      description: "",
    },
    startedBy: null,
  };
}

describe("FixException & exception task handlers — source-map context (#13185)", () => {
  test("buildResolvedSourceContextSection formats original file paths, lines, functions, and snippets", () => {
    const details: ExceptionDetails = makeDetails({
      resolvedFrames: [
        {
          functionName: "e.onSelect",
          fileName: "https://shop.example.com/assets/main.abc123.js",
          lineNumber: 1,
          columnNumber: 46,
          inApp: true,
          resolved: true,
          originalFileName: "src/greet.ts",
          originalLineNumber: 6,
          originalColumnNumber: 17,
          originalFunctionName: "onSelect",
        },
        {
          functionName: "t.run",
          fileName: "https://shop.example.com/assets/vendor.js",
          lineNumber: 1,
          columnNumber: 900,
          inApp: false,
          resolved: false,
        },
      ],
      sourceCodeContext: [
        "src/greet.ts:6 (onSelect)",
        "  5 |",
        "> 6 | export function onSelect(item) {",
        "  7 |   return greet(item.owner);",
      ].join("\n"),
    });

    const section: string =
      ExceptionPullRequestTaskHandler.buildResolvedSourceContextSection(
        details,
      );

    expect(section).toContain("**Source-Map Resolved Frames:**");
    expect(section).toContain("- `src/greet.ts:6:17` in `onSelect`");
    expect(section).not.toContain("vendor.js");
    expect(section).toContain("**Source Code Snippets (from source maps):**");
    expect(section).toContain("export function onSelect(item)");
  });

  test("buildResolvedSourceContextSection returns empty string when no source maps resolved", () => {
    const details: ExceptionDetails = makeDetails({
      stackTrace: "TypeError: boom\n    at e (dist/main.a8f1b2.js:1:48219)",
    });

    expect(
      ExceptionPullRequestTaskHandler.buildResolvedSourceContextSection(
        details,
      ),
    ).toBe("");
  });

  test.each([
    ["FixExceptionTaskHandler", new FixExceptionTaskHandler()],
    [
      "ImproveExceptionHandlingTaskHandler",
      new ImproveExceptionHandlingTaskHandler(),
    ],
    ["WriteRegressionTestTaskHandler", new WriteRegressionTestTaskHandler()],
  ])(
    "%s includes resolved frames and source snippets in the code-agent prompt",
    (_name: string, handler: ExceptionPullRequestTaskHandler) => {
      const details: ExceptionDetails = makeDetails({
        resolvedFrames: [
          {
            functionName: "e.onSelect",
            fileName: "dist/main.abc123.js",
            lineNumber: 1,
            columnNumber: 46,
            inApp: true,
            resolved: true,
            originalFileName: "src/greet.ts",
            originalLineNumber: 6,
            originalColumnNumber: 17,
            originalFunctionName: "onSelect",
          },
        ],
        sourceCodeContext:
          "src/greet.ts:6 (onSelect)\n> 6 | export function onSelect(item) {",
      });

      const prompt: string = (
        handler as unknown as PromptCapableHandler
      ).buildPrompt(details, "apps/web");

      expect(prompt).toContain("`apps/web`");
      expect(prompt).toContain("at onSelect (src/greet.ts:6:17)");
      expect(prompt).toContain("**Source-Map Resolved Frames:**");
      expect(prompt).toContain("`src/greet.ts:6:17` in `onSelect`");
      expect(prompt).toContain("**Source Code Snippets (from source maps):**");
      expect(prompt).toContain("export function onSelect(item)");
    },
  );
});
