import EventEmitter from "events";
import logger from "Common/Server/Utils/Logger";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import ResourceAiAgentService from "Common/Server/Services/ResourceAiAgentService";
import ResourceAiAgentJobService from "Common/Server/Services/ResourceAiAgentJobService";
import KubernetesAiAgentService from "Common/Server/Services/KubernetesAiAgentService";
import KubernetesAiAgentJobService from "Common/Server/Services/KubernetesAiAgentJobService";
import RunnerJobService, {
  PendingJobHintScope,
  Service as RunnerJobServiceClass,
} from "Common/Server/Services/RunnerJobService";
import AiCommandKillSwitch from "Common/Server/Utils/AI/AiCommandKillSwitch";
import ResourceAiAgent from "Common/Models/DatabaseModels/ResourceAiAgent";
import KubernetesAiAgent from "Common/Models/DatabaseModels/KubernetesAiAgent";
import RunnerJob from "Common/Models/DatabaseModels/RunnerJob";
import AiResourceType from "Common/Types/ResourceAiAgent/AiResourceType";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import RunnerJobOrigin from "Common/Types/Runbook/RunnerJobOrigin";
import FakePendingJobValkey from "Common/Tests/Server/TestingUtils/Redis/FakePendingJobValkey";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

/*
 * ---------------------------------------------------------------------------
 * A CLAIM THAT WAITS FOR WORK, ON BOTH AI AGENTS' INGRESSES (#12448).
 *
 * The Kubernetes and resource AI agents asked for a job every 3 seconds. An
 * agent now sends waitSeconds with /claim-next-job, and the ingress holds
 * the claim until a job is enqueued for that agent (announced through
 * Valkey, here in memory) or the wait is over:
 *
 *   { agentId, agentKey }                → { job: null } at once, as always
 *   { agentId, agentKey, waitSeconds }   → { job } as soon as one is
 *                                          enqueued, or, when the wait is
 *                                          over, { job: null,
 *                                          pollAfterSeconds: 0 }
 *
 * The real middleware, router and Response serializer run; the services
 * behind them are stubbed (their own suites, ResourceAiAgentIngress.test and
 * KubernetesAiAgentIngress.test, pin the job's wire shape and every refusal).
 * ---------------------------------------------------------------------------
 */

type RouterFunction = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

interface MockRoute {
  method: string;
  uri: string;
  handlers: Array<RouterFunction>;
}

const mockRoutes: Array<MockRoute> = [];

function mockRegisterRoute(
  method: string,
): (uri: string, ...handlers: Array<RouterFunction>) => void {
  return (uri: string, ...handlers: Array<RouterFunction>): void => {
    mockRoutes.push({ method: method.toUpperCase(), uri, handlers });
  };
}

jest.mock("Common/Server/Utils/Express", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Express",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      ...((actual["default"] as Record<string, unknown>) || {}),
      getRouter: (): Record<string, unknown> => {
        return {
          get: jest.fn().mockImplementation(mockRegisterRoute("get")),
          post: jest.fn().mockImplementation(mockRegisterRoute("post")),
          put: jest.fn().mockImplementation(mockRegisterRoute("put")),
          delete: jest.fn().mockImplementation(mockRegisterRoute("delete")),
        };
      },
    },
  };
});

// Import AFTER the jest.mock calls above (they are hoisted by jest).
import ResourceAiAgentIngressAPI from "../../FeatureSet/Runbook/API/ResourceAiAgentIngress";
import KubernetesAiAgentIngressAPI from "../../FeatureSet/Runbook/API/KubernetesAiAgentIngress";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const RESOURCE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const CLUSTER_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const AGENT_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const OTHER_AGENT_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);
const JOB_ID: ObjectID = new ObjectID("77777777-7777-4777-8777-777777777777");
const REFUSED_JOB_ID: ObjectID = new ObjectID(
  "88888888-8888-4888-8888-888888888888",
);
const AGENT_KEY: string = "ab".repeat(32);

function resourceAgent(): ResourceAiAgent {
  const agent: ResourceAiAgent = new ResourceAiAgent();
  agent.id = AGENT_ID;
  agent.projectId = PROJECT_ID;
  agent.resourceType = AiResourceType.DockerHost;
  agent.resourceId = RESOURCE_ID;
  agent.resourceIdentifier = "web-1";
  agent.connectionStatus = "connected";
  agent.posture = {
    resourceType: AiResourceType.DockerHost,
    resourceIdentifier: "web-1",
    allowWrites: false,
    writeTargets: [],
    protectedTargets: [],
    reachable: true,
  };
  return agent;
}

function resourceJob(payload: JSONObject = {}): RunnerJob {
  const job: RunnerJob = new RunnerJob();
  job.id = JOB_ID;
  job.projectId = PROJECT_ID;
  job.origin = RunnerJobOrigin.AiInvestigation;
  job.resourceType = AiResourceType.DockerHost;
  job.resourceId = RESOURCE_ID;
  job.stepId = "resource-1";
  job.stepType = RunbookStepType.ResourceCommand;
  job.targetResourceAiAgentId = AGENT_ID;
  job.assignedAgentId = AGENT_ID;
  job.timeoutInMs = 30000;
  job.leaseExpiresAt = new Date("2026-12-03T10:00:30.000Z");
  job.payload = {
    resourceType: AiResourceType.DockerHost,
    resourceId: RESOURCE_ID.toString(),
    resourceIdentifier: "web-1",
    program: "docker",
    args: ["ps", "-a"],
    displayCommand: "docker ps -a",
    tier: "Read",
    ...payload,
  };
  return job;
}

function kubernetesAgent(): KubernetesAiAgent {
  const agent: KubernetesAiAgent = new KubernetesAiAgent();
  agent.id = AGENT_ID;
  agent.projectId = PROJECT_ID;
  agent.kubernetesClusterId = CLUSTER_ID;
  agent.connectionStatus = "connected";
  agent.posture = {
    clusterIdentifier: "prod-us",
    inCluster: true,
    allowWrites: false,
  };
  return agent;
}

function kubernetesJob(payload: JSONObject = {}): RunnerJob {
  const job: RunnerJob = new RunnerJob();
  job.id = JOB_ID;
  job.projectId = PROJECT_ID;
  job.origin = RunnerJobOrigin.AiInvestigation;
  job.kubernetesClusterId = CLUSTER_ID;
  job.stepId = "kubectl-1";
  job.stepType = RunbookStepType.Kubectl;
  job.targetKubernetesAiAgentId = AGENT_ID;
  job.assignedAgentId = AGENT_ID;
  job.timeoutInMs = 30000;
  job.leaseExpiresAt = new Date("2026-12-03T10:00:30.000Z");
  job.payload = {
    args: ["get", "pods", "-n", "web"],
    displayCommand: "kubectl get pods -n web",
    tier: "Read",
    kubernetesClusterId: CLUSTER_ID.toString(),
    clusterIdentifier: "prod-us",
    ...payload,
  };
  return job;
}

// One AI agent's ingress, as these tests drive it.
interface AgentKind {
  name: string;
  scopeKind: "resource-agent" | "k8s-agent";
  routes: Array<MockRoute>;
  stubAuthentication: () => void;
  stubClaims: () => jest.SpyInstance;
  job: () => RunnerJob;
  // A job this agent is never served: it carries a credential.
  refusedJob: () => RunnerJob;
  credentialRefusal: string;
}

const resourceKind: AgentKind = {
  name: "the resource AI agent",
  scopeKind: "resource-agent",
  routes: [],
  stubAuthentication: (): void => {
    jest
      .spyOn(ResourceAiAgentService, "authenticate")
      .mockResolvedValue(resourceAgent());
  },
  stubClaims: (): jest.SpyInstance => {
    return jest
      .spyOn(ResourceAiAgentJobService, "claimNextJob")
      .mockResolvedValue(null);
  },
  job: (): RunnerJob => {
    return resourceJob();
  },
  refusedJob: (): RunnerJob => {
    const job: RunnerJob = resourceJob({
      credentialId: "99999999-9999-4999-8999-999999999999",
    });
    job.id = REFUSED_JOB_ID;
    return job;
  },
  credentialRefusal: ResourceAiAgentIngressAPI.CREDENTIAL_REFUSAL,
};

const kubernetesKind: AgentKind = {
  name: "the Kubernetes AI agent",
  scopeKind: "k8s-agent",
  routes: [],
  stubAuthentication: (): void => {
    jest
      .spyOn(KubernetesAiAgentService, "authenticate")
      .mockResolvedValue(kubernetesAgent());
  },
  stubClaims: (): jest.SpyInstance => {
    return jest
      .spyOn(KubernetesAiAgentJobService, "claimNextJob")
      .mockResolvedValue(null);
  },
  job: (): RunnerJob => {
    return kubernetesJob();
  },
  refusedJob: (): RunnerJob => {
    const job: RunnerJob = kubernetesJob({
      credentialId: "99999999-9999-4999-8999-999999999999",
    });
    job.id = REFUSED_JOB_ID;
    return job;
  },
  credentialRefusal: KubernetesAiAgentIngressAPI.CREDENTIAL_REFUSAL,
};

beforeAll(() => {
  mockRoutes.length = 0;
  new ResourceAiAgentIngressAPI();
  resourceKind.routes = mockRoutes.splice(0);
  new KubernetesAiAgentIngressAPI();
  kubernetesKind.routes = mockRoutes.splice(0);
});

// An Express response the handlers write to, and the agent's connection.
class AgentConnection extends EventEmitter {
  public writableFinished: boolean = false;
  public statusCode: number | undefined = undefined;
  public body: JSONObject | undefined = undefined;
  public headers: Record<string, string> = {};
  public answeredAt: number | null = null;

  public status(code: number): AgentConnection {
    this.statusCode = code;
    return this;
  }

  public send(sent: unknown): AgentConnection {
    this.body = sent as JSONObject;
    this.answeredAt = Date.now();
    this.writableFinished = true;
    return this;
  }

  public set(name: string, value: string): AgentConnection {
    this.headers[name] = value;
    return this;
  }

  public setHeader(name: string, value: string): AgentConnection {
    this.headers[name] = value;
    return this;
  }

  // The agent goes away before it is answered.
  public leave(): void {
    this.emit("close");
  }
}

interface Claim {
  connection: AgentConnection;
  // Resolves once the route's handlers are done.
  done: Promise<void>;
  thrownToNext: () => unknown;
}

function claim(kind: AgentKind, body: JSONObject = {}): Claim {
  const route: MockRoute | undefined = kind.routes.find(
    (candidate: MockRoute): boolean => {
      return candidate.method === "POST" && candidate.uri === "/claim-next-job";
    },
  );

  if (!route) {
    throw new Error(`${kind.name}: POST /claim-next-job was never registered`);
  }

  const req: ExpressRequest = {
    params: {},
    query: {},
    headers: {},
    body: { agentId: AGENT_ID.toString(), agentKey: AGENT_KEY, ...body },
  } as unknown as ExpressRequest;

  const connection: AgentConnection = new AgentConnection();
  // What the handler last passed to next(): an error, or the go-ahead.
  const handed: { thrown: unknown; proceeded: boolean } = {
    thrown: undefined,
    proceeded: false,
  };
  const next: NextFunction = ((error?: unknown): void => {
    if (error !== undefined) {
      handed.thrown = error;
      return;
    }

    handed.proceeded = true;
  }) as NextFunction;

  const done: Promise<void> = (async (): Promise<void> => {
    for (const handler of route.handlers) {
      handed.proceeded = false;

      await handler(req, connection as unknown as ExpressResponse, next);

      if (!handed.proceeded) {
        break;
      }
    }
  })();

  return {
    connection,
    done,
    thrownToNext: (): unknown => {
      return handed.thrown;
    },
  };
}

function pause(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

describe.each([resourceKind, kubernetesKind])(
  "POST /claim-next-job of $name, waiting for work",
  (kind: AgentKind) => {
    let valkey: FakePendingJobValkey;
    let claimNextJob: jest.SpyInstance;
    let submitResult: jest.SpyInstance;

    const scope: PendingJobHintScope = {
      kind: kind.scopeKind,
      agentId: AGENT_ID.toString(),
    };

    beforeEach(() => {
      for (const level of ["warn", "info", "error", "debug"] as const) {
        jest.spyOn(logger, level).mockImplementation((): void => {
          return undefined;
        });
      }

      valkey = new FakePendingJobValkey();
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest
        .spyOn(Redis, "getClient")
        .mockReturnValue(valkey as unknown as ClientType);
      jest.spyOn(AiCommandKillSwitch, "isAiOff").mockResolvedValue(false);

      kind.stubAuthentication();
      claimNextJob = kind.stubClaims();
      submitResult = jest
        .spyOn(RunnerJobService, "submitResult")
        .mockResolvedValue(true);
    });

    afterEach(async () => {
      RunnerJobServiceClass.resetPendingJobWatchesForTests();
      await RunnerJobServiceClass.disconnectTerminalSubscriber();
      jest.restoreAllMocks();
    });

    test("an agent that does not ask to wait is answered at once, exactly as before: { job: null }", async () => {
      const watch: jest.SpyInstance = jest.spyOn(
        RunnerJobServiceClass,
        "watchPendingJobs",
      );
      const startedAt: number = Date.now();
      const pending: Claim = claim(kind);

      await pending.done;

      expect(pending.connection.statusCode).toBe(200);
      expect(pending.connection.body).toStrictEqual({ job: null });
      expect(pending.connection.headers["Connection"]).toBeUndefined();
      expect(Date.now() - startedAt).toBeLessThan(500);
      expect(claimNextJob).toHaveBeenCalledTimes(1);
      expect(watch).not.toHaveBeenCalled();
    });

    test("an agent that asks to wait is held, and served within a second of its job's enqueue", async () => {
      const pending: Claim = claim(kind, { waitSeconds: 25 });

      await pause(200);
      expect(pending.connection.answeredAt).toBeNull();
      expect(claimNextJob).toHaveBeenCalledTimes(1);

      claimNextJob.mockResolvedValueOnce(kind.job());
      const enqueuedAt: number = Date.now();
      const created: RunnerJob = kind.job();
      await RunnerJobServiceClass.notifyPendingJobForRow(created);

      await pending.done;

      expect(pending.thrownToNext()).toBeUndefined();
      expect(pending.connection.statusCode).toBe(200);
      expect((pending.connection.body!["job"] as JSONObject)["jobId"]).toBe(
        JOB_ID.toString(),
      );
      expect(pending.connection.body!["pollAfterSeconds"]).toBeUndefined();
      expect(pending.connection.answeredAt! - enqueuedAt).toBeLessThan(1_000);
      expect(claimNextJob).toHaveBeenCalledTimes(2);
    });

    test("nothing enqueued: one claim from Postgres, then { job: null, pollAfterSeconds: 0 } when the wait is over", async () => {
      const startedAt: number = Date.now();
      const pending: Claim = claim(kind, { waitSeconds: 1 });

      await pending.done;

      expect(pending.connection.body).toStrictEqual({
        job: null,
        pollAfterSeconds: 0,
      });
      expect(Date.now() - startedAt).toBeGreaterThanOrEqual(980);
      expect(claimNextJob).toHaveBeenCalledTimes(1);
    });

    test("a job for another agent does not answer this agent's claim", async () => {
      const pending: Claim = claim(kind, { waitSeconds: 1 });

      await pause(100);
      await RunnerJobServiceClass.notifyPendingJobHint({
        kind: kind.scopeKind,
        agentId: OTHER_AGENT_ID.toString(),
      });

      await pending.done;

      expect(pending.connection.body).toStrictEqual({
        job: null,
        pollAfterSeconds: 0,
      });
      expect(claimNextJob).toHaveBeenCalledTimes(1);
    });

    test("the agent leaving ends the wait: nothing more is claimed, nothing is sent", async () => {
      const pending: Claim = claim(kind, { waitSeconds: 25 });

      await pause(100);
      const leftAt: number = Date.now();
      pending.connection.leave();
      await pending.done;

      expect(Date.now() - leftAt).toBeLessThan(500);
      expect(pending.connection.body).toBeUndefined();
      expect(pending.connection.statusCode).toBeUndefined();

      // A job enqueued after it left is not claimed for it here.
      claimNextJob.mockResolvedValue(kind.job());
      await RunnerJobServiceClass.notifyPendingJobHint(scope);
      await pause(50);
      expect(claimNextJob).toHaveBeenCalledTimes(1);
    });

    test("a job failed at the claim does not end the wait: the job behind it is served", async () => {
      claimNextJob
        .mockResolvedValueOnce(kind.refusedJob())
        .mockResolvedValueOnce(kind.job());

      const startedAt: number = Date.now();
      const pending: Claim = claim(kind, { waitSeconds: 25 });

      await pending.done;

      expect(Date.now() - startedAt).toBeLessThan(500);
      expect((pending.connection.body!["job"] as JSONObject)["jobId"]).toBe(
        JOB_ID.toString(),
      );
      expect(submitResult).toHaveBeenCalledWith({
        jobId: REFUSED_JOB_ID,
        agentId: AGENT_ID,
        success: false,
        errorMessage: kind.credentialRefusal,
      });
      expect(claimNextJob).toHaveBeenCalledTimes(2);
    });

    test("a job pending when the agent asks is served at once, without waiting", async () => {
      claimNextJob.mockResolvedValueOnce(kind.job());

      const startedAt: number = Date.now();
      const pending: Claim = claim(kind, { waitSeconds: 25 });

      await pending.done;

      expect(Date.now() - startedAt).toBeLessThan(500);
      expect((pending.connection.body!["job"] as JSONObject)["jobId"]).toBe(
        JOB_ID.toString(),
      );
    });

    test("shutdown: a held claim is answered at once, and the agent's connection is closed", async () => {
      const pending: Claim = claim(kind, { waitSeconds: 25 });

      await pause(100);
      const releasedAt: number = Date.now();
      RunnerJobServiceClass.releasePendingJobWatches();
      await pending.done;

      expect(Date.now() - releasedAt).toBeLessThan(500);
      expect(pending.connection.body).toStrictEqual({
        job: null,
        pollAfterSeconds: 0,
      });
      expect(pending.connection.headers["Connection"]).toBe("close");
    });
  },
);
