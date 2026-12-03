import AIAlertInvestigationRunner, {
  AlertGateDecision,
} from "../../../../Server/Utils/AI/SRE/AlertInvestigationRunner";
import AIInvestigationEngine, {
  InvestigationRequest,
} from "../../../../Server/Utils/AI/SRE/AIInvestigationEngine";
import AIInvestigationQueue, {
  MAX_INVESTIGATION_ATTEMPTS,
} from "../../../../Server/Utils/AI/SRE/InvestigationQueue";
import InvestigationCoverage, {
  AlertSignal,
  CoverageOutcome,
} from "../../../../Server/Utils/AI/SRE/InvestigationCoverage";
import InvestigationEligibility from "../../../../Server/Utils/AI/SRE/InvestigationEligibility";
import InvestigationRules from "../../../../Server/Utils/AI/SRE/InvestigationRules";
import RemediationHandoff from "../../../../Server/Utils/AI/SRE/RemediationHandoff";
import AIConfidenceSignal from "../../../../Server/Utils/AI/SRE/ConfidenceSignal";
import AlertAIContextBuilder from "../../../../Server/Utils/AI/AlertAIContextBuilder";
import ReadAudienceReader, {
  ReadAudienceSubject,
} from "../../../../Server/Utils/ReadAudience/ReadAudienceReader";
import logger from "../../../../Server/Utils/Logger";
import AIRunEventService from "../../../../Server/Services/AIRunEventService";
import ReadAudience from "../../../../Types/BaseDatabase/ReadAudience";
import { readAudienceOf } from "../../../Helpers/ReadAudienceFixtures";
import AlertFeedService from "../../../../Server/Services/AlertFeedService";
import AlertService from "../../../../Server/Services/AlertService";
import AlertSeverityService from "../../../../Server/Services/AlertSeverityService";
import AIRunService from "../../../../Server/Services/AIRunService";
import ProjectService from "../../../../Server/Services/ProjectService";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import AlertSeverity from "../../../../Models/DatabaseModels/AlertSeverity";
import { AlertFeedEventType } from "../../../../Models/DatabaseModels/AlertFeed";
import Project from "../../../../Models/DatabaseModels/Project";
import AIRunType from "../../../../Types/AI/AIRunType";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * WHERE AN ALERT JOINS AN INVESTIGATION, AND WHERE IT IS LET GO (#12350).
 *
 * InvestigationCoverage.test.ts checks the coverage itself; here, the
 * places that call it:
 *   - shouldInvestigateAlert says which signal an alert is - its monitor,
 *     criteria and series - and none for a private alert or one with no
 *     monitor;
 *   - investigateNewAlert lets an alert of a signal in flight join it: its
 *     card says whose investigation covers it, and its auto remediation
 *     waits (true), as for a run of its own; an alert after a rule's wait
 *     starts its own run, as before;
 *   - a completed run posts its report to the alerts it covers, after its
 *     own alert's;
 *   - every way a run settles - the engine (completed or failed), the
 *     context build failing for good, the queue expiring it, the stale
 *     sweep - hands the alerts it covers to auto remediation, a rule's wait
 *     or not, and the run's own alert as before.
 */

/*
 * The queue lazy-requires RemediationHandoff (circular-import avoidance), so
 * the module itself is mocked - the require cache hands back this stub.
 */
jest.mock("../../../../Server/Utils/AI/SRE/RemediationHandoff", () => {
  return {
    __esModule: true,
    default: {
      runForSettledInvestigation: jest.fn(),
    },
  };
});

const handoff: jest.Mock =
  RemediationHandoff.runForSettledInvestigation as unknown as jest.Mock;

const projectId: ObjectID = ObjectID.generate();
const alertId: ObjectID = ObjectID.generate();
const monitorId: ObjectID = ObjectID.generate();

const signal: AlertSignal = {
  monitorId,
  criteriaId: "criteria-offline",
  seriesFingerprint: "series-host-a",
};

afterEach(() => {
  jest.restoreAllMocks();
  handoff.mockReset();
});

describe("the signal an alert is", () => {
  function mockAlert(alert: Partial<Alert> | null): jest.SpyInstance {
    jest
      .spyOn(InvestigationRules, "getAlertScope")
      .mockResolvedValue({ isInScope: true, rulesChecked: 0 });
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: projectId,
    } as unknown as Project);
    jest.spyOn(AlertSeverityService, "findOneById").mockResolvedValue(null);
    jest
      .spyOn(AlertSeverityService, "findBy")
      .mockResolvedValue([{ order: 1 }] as Array<AlertSeverity>);
    jest
      .spyOn(AIRunService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));

    return jest
      .spyOn(AlertService, "findOneById")
      .mockResolvedValue(
        alert ? ({ id: alertId, ...alert } as unknown as Alert) : null,
      );
  }

  function gate(): Promise<AlertGateDecision> {
    return AIAlertInvestigationRunner.shouldInvestigateAlert({
      alertId,
      projectId,
    });
  }

  test("its monitor, the criteria that opened it and its series, read with the alert", async () => {
    const read: jest.SpyInstance = mockAlert({
      monitorId,
      createdCriteriaId: "criteria-offline",
      seriesFingerprint: "series-host-a",
      isPrivate: false,
    });

    const decision: AlertGateDecision = await gate();

    expect(decision.investigate).toBe(true);
    expect(decision.signal).toEqual(signal);
    expect(read.mock.calls[0]![0]).toMatchObject({
      select: {
        monitorId: true,
        createdCriteriaId: true,
        seriesFingerprint: true,
        isPrivate: true,
      },
    });
  });

  test("an alert grouping put in an episode carries its episode (#12573)", async () => {
    const alertEpisodeId: ObjectID = ObjectID.generate();
    const read: jest.SpyInstance = mockAlert({
      monitorId,
      createdCriteriaId: "criteria-offline",
      seriesFingerprint: "series-host-a",
      alertEpisodeId,
      isPrivate: false,
    });

    const decision: AlertGateDecision = await gate();

    expect(decision.signal).toEqual({ ...signal, alertEpisodeId });
    expect(read.mock.calls[0]![0]).toMatchObject({
      select: { alertEpisodeId: true },
    });
  });

  test("an alert with no criteria or series is its monitor's signal alone", async () => {
    mockAlert({ monitorId });

    await expect(gate()).resolves.toMatchObject({
      signal: {
        monitorId,
        criteriaId: undefined,
        seriesFingerprint: undefined,
      },
    });
  });

  test("a private alert, or one with no monitor, is no signal: it joins nothing", async () => {
    mockAlert({ monitorId, isPrivate: true });
    expect((await gate()).signal).toBeUndefined();

    jest.restoreAllMocks();
    mockAlert({ createdCriteriaId: "criteria-offline" });
    expect((await gate()).signal).toBeUndefined();
  });
});

describe("a new alert of a signal OneUptime AI is investigating", () => {
  let recordSkipped: jest.SpyInstance;

  function mockGate(decision: Partial<AlertGateDecision>): void {
    jest
      .spyOn(AIInvestigationEngine, "getDisabledReason")
      .mockResolvedValue(null);
    jest
      .spyOn(AIAlertInvestigationRunner, "shouldInvestigateAlert")
      .mockResolvedValue({
        investigate: true,
        reason: "passed",
        monitorId,
        signal,
        ...decision,
      } as AlertGateDecision);
  }

  beforeEach(() => {
    recordSkipped = jest
      .spyOn(InvestigationEligibility, "recordSkipped")
      .mockResolvedValue(undefined);
  });

  test("joins the investigation in flight: its card names the alert it covers, and its remediation waits for it", async () => {
    mockGate({});
    const coveringRunId: ObjectID = ObjectID.generate();
    const coverOrEnqueue: jest.SpyInstance = jest
      .spyOn(InvestigationCoverage, "coverOrEnqueue")
      .mockResolvedValue({
        covered: true,
        coveringRun: {
          runId: coveringRunId,
          alertId: ObjectID.generate(),
          alertNumber: "ALT-7",
          coverage: "signal",
        },
      });
    const enqueue: jest.SpyInstance = jest.spyOn(
      AIInvestigationQueue,
      "enqueue",
    );

    await expect(
      AIAlertInvestigationRunner.investigateNewAlert({ alertId, projectId }),
    ).resolves.toBe(true);

    expect(coverOrEnqueue).toHaveBeenCalledWith(
      expect.objectContaining({ projectId, alertId, signal }),
    );
    expect(recordSkipped).toHaveBeenCalledWith(
      { alertId, projectId },
      "covered_by_investigation",
      undefined,
      { coveringAlertNumber: "ALT-7" },
    );
    expect(enqueue).not.toHaveBeenCalled();
  });

  test("a covering alert with no number is not named", async () => {
    mockGate({});
    jest.spyOn(InvestigationCoverage, "coverOrEnqueue").mockResolvedValue({
      covered: true,
      coveringRun: {
        runId: ObjectID.generate(),
        alertId: ObjectID.generate(),
        coverage: "signal",
      },
    });

    await AIAlertInvestigationRunner.investigateNewAlert({
      alertId,
      projectId,
    });

    expect(recordSkipped).toHaveBeenCalledWith(
      { alertId, projectId },
      "covered_by_investigation",
      undefined,
      {},
    );
  });

  test("with nothing to join, its own run starts through the coverage, of the provider its rules pick", async () => {
    const llmProviderId: ObjectID = ObjectID.generate();
    mockGate({ llmProviderId });
    const runId: ObjectID = ObjectID.generate();
    const enqueue: jest.SpyInstance = jest
      .spyOn(AIInvestigationQueue, "enqueue")
      .mockResolvedValue(runId);
    const coverOrEnqueue: jest.SpyInstance = jest
      .spyOn(InvestigationCoverage, "coverOrEnqueue")
      .mockImplementation(
        async (data: {
          enqueue: () => Promise<ObjectID | null>;
        }): Promise<CoverageOutcome> => {
          return { covered: false, enqueuedRunId: await data.enqueue() };
        },
      );

    await expect(
      AIAlertInvestigationRunner.investigateNewAlert({ alertId, projectId }),
    ).resolves.toBe(true);

    expect(coverOrEnqueue).toHaveBeenCalledWith(
      expect.objectContaining({ signal, llmProviderId }),
    );
    expect(enqueue).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId,
        subjectAlertId: alertId,
        subjectMonitorId: monitorId,
        llmProviderId,
      }),
    );
    expect(recordSkipped).not.toHaveBeenCalledWith(
      expect.anything(),
      "covered_by_investigation",
      expect.anything(),
      expect.anything(),
    );
  });

  test("an own run the queue does not take is none: its remediation does not wait", async () => {
    mockGate({});
    jest
      .spyOn(InvestigationCoverage, "coverOrEnqueue")
      .mockResolvedValue({ covered: false, enqueuedRunId: null });

    await expect(
      AIAlertInvestigationRunner.investigateNewAlert({ alertId, projectId }),
    ).resolves.toBe(false);
  });

  test("an alert that is no signal starts its own run without looking for one to join", async () => {
    mockGate({ signal: undefined });
    const coverOrEnqueue: jest.SpyInstance = jest.spyOn(
      InvestigationCoverage,
      "coverOrEnqueue",
    );
    jest
      .spyOn(AIInvestigationQueue, "enqueue")
      .mockResolvedValue(ObjectID.generate());

    await expect(
      AIAlertInvestigationRunner.investigateNewAlert({ alertId, projectId }),
    ).resolves.toBe(true);
    expect(coverOrEnqueue).not.toHaveBeenCalled();
  });

  test("an alert whose rule's wait has ended starts its own run, as before: its remediation did not wait", async () => {
    mockGate({});
    const coverOrEnqueue: jest.SpyInstance = jest.spyOn(
      InvestigationCoverage,
      "coverOrEnqueue",
    );
    const enqueue: jest.SpyInstance = jest
      .spyOn(AIInvestigationQueue, "enqueue")
      .mockResolvedValue(ObjectID.generate());

    await AIAlertInvestigationRunner.investigateNewAlert({
      alertId,
      projectId,
      afterWaitMinutes: 15,
    });

    expect(coverOrEnqueue).not.toHaveBeenCalled();
    expect(enqueue).toHaveBeenCalledWith(
      expect.objectContaining({ ruleWaitMinutes: 15 }),
    );
  });
});

describe("the engine run of an alert investigation", () => {
  const runId: ObjectID = ObjectID.generate();
  // What the attempt told its model of the other series the run covers.
  const briefedAlertIds: ReadonlySet<string> = new Set<string>([
    ObjectID.generate().toString(),
  ]);
  const readNote: jest.Mock = jest.fn();

  // The engine's request, as the runner hands it over.
  async function requestOf(
    isRemediationReleased: boolean,
  ): Promise<InvestigationRequest> {
    let request: InvestigationRequest | null = null;

    jest
      .spyOn(AIInvestigationEngine, "executeRun")
      .mockImplementation(
        async (data: { request: InvestigationRequest }): Promise<void> => {
          request = data.request;
        },
      );

    await (
      AIAlertInvestigationRunner as unknown as {
        runInvestigationEngine: (
          data: Record<string, unknown>,
        ) => Promise<void>;
      }
    ).runInvestigationEngine({
      aiRunId: runId,
      projectId,
      alertId,
      attemptCount: 1,
      isRemediationReleased,
      contextSummary: "",
      promptOmissions: {},
      contextNotes: [],
      subjectStartedAt: undefined,
      runLimits: {},
      additionalInstructions: [],
      extraTools: [],
      codeRepositoryAllowance: {},
      aiContextRules: [],
      readAudience: {},
      briefing: {
        readNote,
        getBriefedAlertIds: (): ReadonlySet<string> => {
          return briefedAlertIds;
        },
      },
    });

    return request!;
  }

  test("before each step, the run asks what joined it while it worked (#12573)", async () => {
    readNote.mockResolvedValue("More alerts joined this investigation.");

    const request: InvestigationRequest = await requestOf(false);

    await expect(request.getNewContext!()).resolves.toBe(
      "More alerts joined this investigation.",
    );
    expect(readNote).toHaveBeenCalledTimes(1);
  });

  test("a completed run's report goes to its own alert, then to the alerts it covers", async () => {
    const order: Array<string> = [];
    jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockImplementation(async (): Promise<undefined> => {
        order.push("own alert");
        return undefined;
      });
    jest
      .spyOn(AIConfidenceSignal, "shouldSendWorkspaceNotification")
      .mockReturnValue(true);
    jest
      .spyOn(AIConfidenceSignal, "shouldEnqueueInstrumentationTask")
      .mockReturnValue(false);
    const postToCovered: jest.SpyInstance = jest
      .spyOn(InvestigationCoverage, "postReportToCoveredAlerts")
      .mockImplementation(async (): Promise<void> => {
        order.push("covered alerts");
      });

    const request: InvestigationRequest = await requestOf(false);
    const buildReportWithLead: jest.Mock = jest.fn();
    await request.postAnalysis!({
      analysisMarkdown: "## Root cause\n\nDisk full.",
      confidence: {} as never,
      result: {} as never,
      buildReportWithLead,
    });

    expect(order).toEqual(["own alert", "covered alerts"]);
    expect(AlertFeedService.createAlertFeedItem).toHaveBeenCalledWith(
      expect.objectContaining({
        alertId,
        alertFeedEventType: AlertFeedEventType.RootCause,
      }),
    );
    // Each covered alert's report opens with a line that names its series.
    expect(postToCovered).toHaveBeenCalledWith({
      projectId,
      runId,
      analysisMarkdown: "## Root cause\n\nDisk full.",
      buildReportWithLead,
      briefedAlertIds,
    });
  });

  test.each([
    ["its own alert's remediation waited", false, 1],
    ["a rule made its own alert wait", true, 0],
  ])(
    "a settled run hands off the alerts it covers, whatever its own alert did: %s",
    async (
      _how: string,
      isRemediationReleased: boolean,
      ownHandOffs: number,
    ) => {
      const handOffCovered: jest.SpyInstance = jest
        .spyOn(InvestigationCoverage, "handOffCoveredAlerts")
        .mockResolvedValue(undefined);

      const request: InvestigationRequest = await requestOf(
        isRemediationReleased,
      );
      await request.onSettled!();

      expect(handOffCovered).toHaveBeenCalledWith({ projectId, runId });
      expect(handoff).toHaveBeenCalledTimes(ownHandOffs);
    },
  );
});

describe("an alert investigation whose context cannot be built", () => {
  const runId: ObjectID = ObjectID.generate();

  beforeEach(() => {
    jest
      .spyOn(AIRunEventService, "appendEventToRun")
      .mockResolvedValue(undefined);
    jest.spyOn(AIRunService, "attemptStatusTransition").mockResolvedValue(1);
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
    jest
      .spyOn(ReadAudienceReader, "forSubject")
      .mockImplementation(
        async (subject: ReadAudienceSubject): Promise<ReadAudience> => {
          return readAudienceOf({ projectId: subject.projectId });
        },
      );
    jest
      .spyOn(AIInvestigationEngine, "executeRun")
      .mockResolvedValue(undefined);
    jest
      .spyOn(AlertAIContextBuilder, "buildAlertContext")
      .mockRejectedValue(new Error("Database not connected"));
  });

  test("hands off the alerts it covers once it fails for good, and not while it will be tried again", async () => {
    const handOffCovered: jest.SpyInstance = jest
      .spyOn(InvestigationCoverage, "handOffCoveredAlerts")
      .mockResolvedValue(undefined);

    await AIAlertInvestigationRunner.executeInvestigation({
      aiRunId: runId,
      projectId,
      alertId,
      attemptCount: 1,
    });

    expect(handOffCovered).not.toHaveBeenCalled();
    expect(handoff).not.toHaveBeenCalled();

    await AIAlertInvestigationRunner.executeInvestigation({
      aiRunId: runId,
      projectId,
      alertId,
      attemptCount: MAX_INVESTIGATION_ATTEMPTS,
    });

    expect(handOffCovered).toHaveBeenCalledWith({ projectId, runId });
    expect(handoff).toHaveBeenCalledWith(
      expect.objectContaining({ projectId, alertId }),
    );
  });
});

describe("the queue settling an alert investigation hands off the alerts it covers", () => {
  const runId: ObjectID = ObjectID.generate();

  function mockHandOffCovered(): jest.SpyInstance {
    return jest
      .spyOn(InvestigationCoverage, "handOffCoveredAlerts")
      .mockResolvedValue(undefined);
  }

  test("the stale sweep, when it fails the run for good", async () => {
    const handOffCovered: jest.SpyInstance = mockHandOffCovered();
    jest.spyOn(AIRunService, "attemptStatusTransition").mockResolvedValue(1);

    await expect(
      AIInvestigationQueue.requeueOrMarkStale({
        id: runId,
        attemptCount: MAX_INVESTIGATION_ATTEMPTS,
        runType: AIRunType.Investigation,
        projectId,
        triggeredByAlertId: alertId,
      }),
    ).resolves.toBe("stale");

    expect(handOffCovered).toHaveBeenCalledWith({ projectId, runId });
    expect(handoff).toHaveBeenCalledWith(
      expect.objectContaining({ projectId, alertId }),
    );
  });

  test("a run a rule made wait: the alerts it covers are handed off, its own alert is not", async () => {
    const handOffCovered: jest.SpyInstance = mockHandOffCovered();
    jest.spyOn(AIRunService, "attemptStatusTransition").mockResolvedValue(1);

    await AIInvestigationQueue.requeueOrMarkStale({
      id: runId,
      attemptCount: MAX_INVESTIGATION_ATTEMPTS,
      runType: AIRunType.Investigation,
      projectId,
      triggeredByAlertId: alertId,
      ruleWaitMinutes: 10,
    });

    expect(handOffCovered).toHaveBeenCalledWith({ projectId, runId });
    expect(handoff).not.toHaveBeenCalled();
  });

  test("the queue expiring the run", async () => {
    const handOffCovered: jest.SpyInstance = mockHandOffCovered();
    jest
      .spyOn(AIRunService, "findBy")
      .mockResolvedValueOnce([
        {
          id: runId,
          projectId,
          runType: AIRunType.Investigation,
          triggeredByAlertId: alertId,
        } as unknown as AIRun,
      ])
      .mockResolvedValueOnce([]);
    jest.spyOn(AIRunService, "attemptStatusTransition").mockResolvedValue(1);

    await AIInvestigationQueue.processQueuedRuns();

    expect(handOffCovered).toHaveBeenCalledWith({ projectId, runId });
    expect(handoff).toHaveBeenCalledWith(
      expect.objectContaining({ projectId, alertId }),
    );
  });

  test("a run requeued, or settled by another, hands off nothing", async () => {
    const handOffCovered: jest.SpyInstance = mockHandOffCovered();
    jest.spyOn(AIRunService, "attemptStatusTransition").mockResolvedValue(1);

    await expect(
      AIInvestigationQueue.requeueOrMarkStale({
        id: runId,
        attemptCount: 1,
        runType: AIRunType.Investigation,
        projectId,
        triggeredByAlertId: alertId,
      }),
    ).resolves.toBe("requeued");

    jest.spyOn(AIRunService, "attemptStatusTransition").mockResolvedValue(0);

    await expect(
      AIInvestigationQueue.requeueOrMarkStale({
        id: runId,
        attemptCount: MAX_INVESTIGATION_ATTEMPTS,
        runType: AIRunType.Investigation,
        projectId,
        triggeredByAlertId: alertId,
      }),
    ).resolves.toBe("noop");

    expect(handOffCovered).not.toHaveBeenCalled();
    expect(handoff).not.toHaveBeenCalled();
  });

  test("an incident's investigation covers no alert", async () => {
    const handOffCovered: jest.SpyInstance = mockHandOffCovered();
    jest.spyOn(AIRunService, "attemptStatusTransition").mockResolvedValue(1);

    await AIInvestigationQueue.requeueOrMarkStale({
      id: runId,
      attemptCount: MAX_INVESTIGATION_ATTEMPTS,
      runType: AIRunType.Investigation,
      projectId,
      triggeredByIncidentId: ObjectID.generate(),
    });

    expect(handOffCovered).not.toHaveBeenCalled();
    expect(handoff).toHaveBeenCalledTimes(1);
  });

  test("a hand-off of the covered alerts that fails still hands off the run's own alert", async () => {
    jest
      .spyOn(InvestigationCoverage, "handOffCoveredAlerts")
      .mockRejectedValue(new Error("db down"));
    jest.spyOn(AIRunService, "attemptStatusTransition").mockResolvedValue(1);

    await AIInvestigationQueue.requeueOrMarkStale({
      id: runId,
      attemptCount: MAX_INVESTIGATION_ATTEMPTS,
      runType: AIRunType.Investigation,
      projectId,
      triggeredByAlertId: alertId,
    });

    expect(handoff).toHaveBeenCalledWith(
      expect.objectContaining({ projectId, alertId }),
    );
  });
});
