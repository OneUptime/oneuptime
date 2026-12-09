import AIAgentDataAPI from "../../../Server/API/AIAgentDataAPI";
import AIRunService from "../../../Server/Services/AIRunService";
import CodeRepositoryService from "../../../Server/Services/CodeRepositoryService";
import ServiceService from "../../../Server/Services/ServiceService";
import TelemetryExceptionService from "../../../Server/Services/TelemetryExceptionService";
import TelemetrySourceMapService from "../../../Server/Services/TelemetrySourceMapService";
import CodeFixAgentAuth, {
  CodeFixAgentSource,
} from "../../../Server/Utils/AI/CodeFix/CodeFixAgentAuth";
import ExceptionFixStartedBy from "../../../Server/Utils/AI/CodeFix/ExceptionFixStartedBy";
import ExceptionStackFrameEnricher from "../../../Server/Utils/Telemetry/ExceptionStackFrameEnricher";
import SourceMapResolver from "../../../Server/Utils/Telemetry/SourceMapResolver";
import Response from "../../../Server/Utils/Response";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import AIRun from "../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../Models/DatabaseModels/CodeRepository";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import AIRunType from "../../../Types/AI/AIRunType";
import CodeRepositoryType from "../../../Types/CodeRepository/CodeRepositoryType";
import {
  MinifiedStackFrame,
  ResolveStackTraceResult,
  ResolvedStackFrame,
} from "../../../Types/Telemetry/SourceMap";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { credentialCheckProving } from "../TestingUtils/CodeFixAgentCredential";
import { mockRouter } from "./Helpers";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendJsonObjectResponse: jest.fn(),
    sendEmptySuccessResponse: jest.fn(),
    sendEntityResponse: jest.fn(),
    sendErrorResponse: jest.fn(),
    redirect: jest.fn(),
  };
});

const DETAILS_ROUTE: string = "/ai-agent-data/get-exception-details";
const REPOS_ROUTE: string = "/ai-agent-data/get-code-repositories";

const FIXTURE_MAP: string = JSON.stringify({
  version: 3,
  file: "main.abc123.js",
  names: ["greet", "name", "onSelect"],
  sources: ["webpack://storefront/./src/greet.ts"],
  sourcesContent: [
    [
      "export function greet(user) {",
      "  const name = user.name;",
      "  return `Hello, ${name}!`;",
      "}",
      "",
      "export function onSelect(item) {",
      '  const password = "superSecretValue99";',
      "  return greet(item.owner);",
      "}",
    ].join("\n"),
  ],
  mappings: "AAAgBA,oBACRC,yBAIQC,eACPF",
});

function jsonResponse(): JSONObject | undefined {
  const sendJson: jest.Mock =
    Response.sendJsonObjectResponse as unknown as jest.Mock;
  return sendJson.mock.calls[0]?.[2] as JSONObject | undefined;
}

describe("AIAgentDataAPI source-map enrichment (#13185)", () => {
  let projectId: ObjectID;
  let serviceId: ObjectID;
  let exceptionId: ObjectID;
  let workerId: ObjectID;
  let taskId: ObjectID;

  function heldRun(): AIRun {
    const run: AIRun = new AIRun();
    run.id = taskId;
    run.projectId = projectId;
    run.runType = AIRunType.CodeFix;
    run.status = AIRunStatus.Running;
    run.aiAgentId = workerId;
    run.triggeredByTelemetryExceptionId = exceptionId;
    return run;
  }

  beforeAll(() => {
    mockRouter.routes.length = 0;
    new AIAgentDataAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();
    ExceptionStackFrameEnricher.clearCache();
    projectId = ObjectID.generate();
    serviceId = ObjectID.generate();
    exceptionId = ObjectID.generate();
    workerId = ObjectID.generate();
    taskId = ObjectID.generate();

    jest.spyOn(CodeFixAgentAuth, "checkCredential").mockResolvedValue(
      credentialCheckProving({
        id: workerId,
        projectId,
        source: CodeFixAgentSource.AIAgent,
      }),
    );
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(heldRun());
    jest
      .spyOn(CodeFixAgentAuth, "deniesAccessToProject")
      .mockReturnValue(false);
    jest.spyOn(ServiceService, "findOneById").mockResolvedValue(null);
    jest.spyOn(ExceptionFixStartedBy, "read").mockResolvedValue(null);
  });

  afterEach(() => {
    ExceptionStackFrameEnricher.clearCache();
    jest.restoreAllMocks();
  });

  async function post(route: string): Promise<void> {
    const req: ExpressRequest = {
      params: {},
      query: {},
      body: {
        aiAgentId: workerId.toString(),
        aiAgentKey: "agent-key",
        exceptionId: exceptionId.toString(),
        taskId: taskId.toString(),
      },
      headers: {},
    } as unknown as ExpressRequest;
    const res: ExpressResponse = {} as ExpressResponse;
    const next: NextFunction = jest.fn() as unknown as NextFunction;

    await mockRouter.match("POST", route).handlerFunction(req, res, next);
  }

  test("get-exception-details returns resolved stackTrace, resolvedFrames, and redacted sourceCodeContext when source maps resolve", async () => {
    jest.spyOn(TelemetryExceptionService, "findOneById").mockResolvedValue({
      _id: exceptionId.toString(),
      id: exceptionId,
      projectId,
      primaryEntityId: serviceId,
      lastSeenInRelease: "web-2.1.0",
      message: "Cannot read properties of undefined (reading 'owner')",
      stackTrace:
        "TypeError: Cannot read properties of undefined\n    at e.onSelect (https://shop.example.com/assets/main.abc123.js:1:46)",
      exceptionType: "TypeError",
      fingerprint: "fp-1",
    } as unknown as TelemetryException);

    jest
      .spyOn(TelemetrySourceMapService, "resolveFramesForService")
      .mockImplementation(
        async (data: {
          projectId: ObjectID;
          serviceId: ObjectID;
          serviceVersion: string;
          frames: Array<MinifiedStackFrame>;
        }): Promise<ResolveStackTraceResult> => {
          const resolved: Array<ResolvedStackFrame> =
            SourceMapResolver.resolveFrames(data.frames, [
              { bundlePath: "assets/main.abc123.js", content: FIXTURE_MAP },
            ]);
          return {
            frames: resolved,
            resolvedCount: 1,
            sourceMapCount: 1,
            sourceMapsSkippedForSize: 0,
          };
        },
      );

    await post(DETAILS_ROUTE);

    const response: JSONObject = jsonResponse()!;
    const exc: JSONObject = response["exception"] as JSONObject;

    expect(exc["stackTrace"]).toContain("at onSelect (src/greet.ts:6:17)");
    expect(Array.isArray(exc["resolvedFrames"])).toBe(true);
    expect(
      (exc["resolvedFrames"] as Array<JSONObject>)[0]!["originalFileName"],
    ).toBe("src/greet.ts");
    expect(exc["sourceCodeContext"]).toContain("src/greet.ts:6 (onSelect)");
    expect(exc["sourceCodeContext"]).toContain(
      "export function onSelect(item)",
    );
    expect(String(exc["sourceCodeContext"])).not.toContain(
      "superSecretValue99",
    );
  });

  test("get-exception-details omits resolvedFrames and sourceCodeContext when no source maps exist", async () => {
    jest.spyOn(TelemetryExceptionService, "findOneById").mockResolvedValue({
      _id: exceptionId.toString(),
      id: exceptionId,
      projectId,
      primaryEntityId: serviceId,
      lastSeenInRelease: "web-unmapped",
      message: "boom",
      stackTrace: "TypeError: boom\n    at e (dist/main.a8f1b2.js:1:48219)",
      exceptionType: "TypeError",
      fingerprint: "fp-2",
    } as unknown as TelemetryException);

    jest
      .spyOn(TelemetrySourceMapService, "resolveFramesForService")
      .mockResolvedValue({
        frames: [
          {
            functionName: "e",
            fileName: "dist/main.a8f1b2.js",
            lineNumber: 1,
            columnNumber: 48219,
            inApp: true,
            resolved: false,
          },
        ],
        resolvedCount: 0,
        sourceMapCount: 0,
        sourceMapsSkippedForSize: 0,
      });

    await post(DETAILS_ROUTE);

    const exc: JSONObject = jsonResponse()!["exception"] as JSONObject;
    expect(exc["stackTrace"]).toContain("dist/main.a8f1b2.js:1:48219");
    expect(exc["resolvedFrames"]).toBeUndefined();
    expect(exc["sourceCodeContext"]).toBeUndefined();
  });

  test("get-code-repositories forwards serviceId and release versions so CodeRepositoryService resolves minified stack traces", async () => {
    const repoId: ObjectID = ObjectID.generate();

    jest.spyOn(TelemetryExceptionService, "findOneById").mockResolvedValue({
      _id: exceptionId.toString(),
      id: exceptionId,
      projectId,
      primaryEntityId: serviceId,
      firstSeenInRelease: "web-2.0.0",
      lastSeenInRelease: "web-2.1.0",
      stackTrace:
        "TypeError: boom\n    at e.onSelect (https://shop.example.com/assets/main.abc123.js:1:46)",
    } as unknown as TelemetryException);

    const resolveSpy: SpyInstance<
      typeof CodeRepositoryService.resolveRepositoryForException
    > = jest
      .spyOn(CodeRepositoryService, "resolveRepositoryForException")
      .mockResolvedValue({
        codeRepositoryId: repoId.toString(),
        organizationName: "acme",
        repositoryName: "storefront",
        servicePathInRepository: "apps/web",
        method: "stack-trace",
        evidence: "Matched src/greet.ts in acme/storefront",
      });

    const repo: CodeRepository = new CodeRepository();
    repo._id = repoId.toString();
    repo.name = "storefront";
    repo.repositoryHostedAt = CodeRepositoryType.GitHub;
    repo.organizationName = "acme";
    repo.repositoryName = "storefront";
    repo.mainBranchName = "main";

    jest
      .spyOn(CodeRepositoryService, "findOneById")
      .mockResolvedValue(repo as never);

    await post(REPOS_ROUTE);

    expect(resolveSpy).toHaveBeenCalledTimes(1);
    const args: Parameters<
      typeof CodeRepositoryService.resolveRepositoryForException
    >[0] = resolveSpy.mock.calls[0]![0];
    expect(args.serviceId?.toString()).toBe(serviceId.toString());
    expect(args.serviceVersion).toBe("web-2.1.0");
    expect(args.fallbackServiceVersion).toBe("web-2.0.0");

    const response: JSONObject = jsonResponse()!;
    const repos: Array<JSONObject> = response[
      "repositories"
    ] as Array<JSONObject>;
    expect(repos).toHaveLength(1);
    expect(repos[0]!["servicePathInRepository"]).toBe("apps/web");
  });
});
