/*
 * The two jsonb writes the probe ingest worker makes itself, before (or
 * instead of) handing the payload to monitorResource:
 *
 *   - Monitor.incomingEmailMonitorRequest, the last email an Incoming Email
 *     monitor received;
 *   - MonitorTest.monitorStepProbeResponse, a "test monitor" run's result.
 *
 * Postgres refuses a NUL anywhere in a jsonb value ("unsupported Unicode
 * escape sequence"), and both payloads are whatever an outside party sent:
 * an email body or attachment name, the body an endpoint returned. One NUL
 * failed the write - and the email write comes BEFORE monitorResource, so
 * the email was never evaluated and the job failed on every retry.
 *
 * The writes are stubbed to refuse exactly what Postgres refuses
 * (Common/Tests/Helpers/PostgresJsonbInput). MonitorResource is mocked
 * wholesale: it is an assertion target here, and importing it for real drags
 * in the isolated-vm sandbox the criteria evaluator uses.
 */

jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return {
    __esModule: true,
    default: {
      monitorResource: jest.fn(() => {
        return Promise.resolve({});
      }),
    },
  };
});

jest.mock("Common/Server/Services/MonitorService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      // The key's lookup, by its value, through findOneBy above (#9012).
      findOneByPresentedKey: (
        jest.requireActual("./Helpers/PresentedKeyByValue") as {
          default: unknown;
        }
      ).default,
      updateColumnsByIdWithoutHooks: jest.fn(),
      getEnabledMonitorQuery: jest.fn(() => {
        return {};
      }),
    },
  };
});

jest.mock("Common/Server/Services/MonitorTestService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: jest.fn(),
      mergeStepProbeResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import {
  processIncomingEmailFromQueue,
  processProbeFromQueue,
} from "../../FeatureSet/Telemetry/Jobs/ProbeIngest/ProcessProbeIngest";
import {
  IncomingEmailJobData,
  ProbeIngestJobData,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import MonitorService from "Common/Server/Services/MonitorService";
import MonitorTestService from "Common/Server/Services/MonitorTestService";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import { MonitorStepProbeResponse } from "Common/Models/DatabaseModels/MonitorProbe";
import MonitorTest from "Common/Models/DatabaseModels/MonitorTest";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import IncomingEmailMonitorRequest from "Common/Types/Monitor/IncomingEmailMonitor/IncomingEmailMonitorRequest";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import {
  assertJsonbAccepts,
  jsonbWouldRefuse,
} from "Common/Tests/Helpers/PostgresJsonbInput";
import { beforeEach, describe, expect, it, jest } from "@jest/globals";

const EMAIL_SECRET: string = "b1946ac9-2492-4b0f-9b2f-ee9b6cbe36ba";
const MONITOR_ID: string = "8f14e45f-ceea-467a-9575-1b0d0d3e7a9c";
const PROJECT_ID: string = "3c6e0b8a-9c15-4f8b-a1d2-7e5f4c3b2a19";
const TEST_ID: string = "6f1c3c8e-2b7a-4d4e-9f0a-1c2d3e4f5a6b";
const STEP_ID: string = "9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d";
// The probe that ran the test: the one the probe ingest route authenticated.
const PROBE_ID: string = "44444444-4444-4444-8444-444444444444";

const monitorResource: jest.Mock =
  MonitorResourceUtil.monitorResource as unknown as jest.Mock;

const findOneBy: jest.Mock = MonitorService.findOneBy as unknown as jest.Mock;

const updateColumns: jest.MockedFunction<
  typeof MonitorService.updateColumnsByIdWithoutHooks
> = jest.mocked(MonitorService.updateColumnsByIdWithoutHooks);

const mergeStepProbeResponse: jest.MockedFunction<
  typeof MonitorTestService.mergeStepProbeResponse
> = jest.mocked(MonitorTestService.mergeStepProbeResponse);

const findTestById: jest.Mock =
  MonitorTestService.findOneById as unknown as jest.Mock;

// The first bytes of a ZIP archive, as a probe or a mail parser decodes them.
const ZIP_TEXT: string = "PK\u0003\u0004\u0014\u0000\u0000\u0000\u0008\u0000";
const STORED_ZIP_TEXT: string =
  "PK\u0003\u0004\u0014\uFFFD\uFFFD\uFFFD\u0008\uFFFD";

type EmailJobFunction = (
  overrides?: Partial<IncomingEmailJobData>,
) => ProbeIngestJobData;

const emailJob: EmailJobFunction = (
  overrides?: Partial<IncomingEmailJobData>,
): ProbeIngestJobData => {
  return {
    jobType: "incoming-email",
    ingestionTimestamp: new Date("2026-10-06T10:00:00.000Z"),
    incomingEmail: {
      secretKey: EMAIL_SECRET,
      emailFrom: "backups@acme.example",
      emailTo: `monitor-${EMAIL_SECRET}@inbound.oneuptime.example`,
      emailSubject: "Nightly backup\u0000 completed",
      emailBody: `Backup log follows:\n${ZIP_TEXT}`,
      emailBodyHtml: "<pre>\u0000</pre>",
      emailHeaders: {
        "X-Backup-Run": "run\u000042",
      },
      attachments: [
        {
          filename: "backup\u0000.zip",
          contentType: "application/zip",
          size: 2048,
        },
      ],
      ...overrides,
    },
  } as ProbeIngestJobData;
};

type PersistedEmailFunction = () => JSONObject;

// What was written to Monitor.incomingEmailMonitorRequest.
const persistedEmail: PersistedEmailFunction = (): JSONObject => {
  expect(updateColumns).toHaveBeenCalledTimes(1);

  const input: JSONObject = (
    updateColumns.mock.calls as unknown as Array<Array<JSONObject>>
  )[0]![0] as JSONObject;

  return (input["data"] as JSONObject)[
    "incomingEmailMonitorRequest"
  ] as JSONObject;
};

// A write of Monitor's columns, as updateColumnsByIdWithoutHooks takes it.
type ColumnsWrite = Parameters<
  typeof MonitorService.updateColumnsByIdWithoutHooks
>[0];

type RefuseLikePostgresFunction = (write: ColumnsWrite) => Promise<void>;

// Every column value, checked the way the driver binds it.
const refuseLikePostgres: RefuseLikePostgresFunction = (
  write: ColumnsWrite,
): Promise<void> => {
  // Read as a plain record: Object.values over Monitor's deep partial type is too deep for tsc.
  const columns: Record<string, unknown> = write.data;
  const values: Array<unknown> = Object.values(columns);

  for (const value of values) {
    assertJsonbAccepts(value);
  }

  return Promise.resolve();
};

beforeEach(() => {
  monitorResource.mockClear();
  updateColumns.mockReset();
  mergeStepProbeResponse.mockReset();
  findOneBy.mockReset();
  findTestById.mockReset();

  updateColumns.mockImplementation(refuseLikePostgres);

  // A test whose row is gone by now: its result is still masked.
  findTestById.mockImplementation(() => {
    return Promise.resolve(null);
  });

  mergeStepProbeResponse.mockImplementation(
    (data: {
      monitorStepProbeResponse: MonitorStepProbeResponse;
    }): Promise<boolean> => {
      // The service binds JSON.stringify(monitorStepProbeResponse)::jsonb.
      assertJsonbAccepts(data.monitorStepProbeResponse);
      // The test was handed to the probe that reported it: one row written.
      return Promise.resolve(true);
    },
  );

  findOneBy.mockImplementation(() => {
    const monitor: Monitor = new Monitor();
    monitor._id = MONITOR_ID;
    monitor.projectId = new ObjectID(PROJECT_ID);
    monitor.incomingEmailSecretKey = new ObjectID(EMAIL_SECRET);
    return Promise.resolve(monitor);
  });
});

describe("An Incoming Email monitor's email with NUL in it", () => {
  it("is stored, then evaluated - the job no longer fails before monitorResource", async () => {
    await expect(
      processIncomingEmailFromQueue(emailJob()),
    ).resolves.toBeUndefined();

    expect(updateColumns).toHaveBeenCalledTimes(1);
    expect(monitorResource).toHaveBeenCalledTimes(1);
    expect(jsonbWouldRefuse(persistedEmail())).toBe(false);
  });

  it("stores U+FFFD wherever the email held NUL", async () => {
    await processIncomingEmailFromQueue(emailJob());

    const stored: JSONObject = persistedEmail();

    expect(stored["emailSubject"]).toBe("Nightly backup\uFFFD completed");
    expect(stored["emailBody"]).toBe(`Backup log follows:\n${STORED_ZIP_TEXT}`);
    expect(stored["emailBodyHtml"]).toBe("<pre>\uFFFD</pre>");
    expect(stored["emailHeaders"]).toEqual({ "X-Backup-Run": "run\uFFFD42" });
    expect(stored["attachments"]).toEqual([
      {
        filename: "backup\uFFFD.zip",
        contentType: "application/zip",
        size: 2048,
      },
    ]);
  });

  it("still masks the monitor's own address in the stored copy", async () => {
    await processIncomingEmailFromQueue(
      emailJob({
        emailBody: `Sent to monitor-${EMAIL_SECRET}@inbound.oneuptime.example\u0000`,
      }),
    );

    const stored: JSONObject = persistedEmail();

    expect(JSON.stringify(stored).includes(EMAIL_SECRET)).toBe(false);
    expect(stored["emailBody"]).toBe(
      "Sent to monitor-[REDACTED]@inbound.oneuptime.example\uFFFD",
    );
  });

  it("is evaluated exactly as it arrived", async () => {
    await processIncomingEmailFromQueue(emailJob());

    const evaluated: IncomingEmailMonitorRequest = (
      monitorResource.mock.calls as unknown as Array<Array<unknown>>
    )[0]![0] as IncomingEmailMonitorRequest;

    // Criteria such as "Email body contains" see the NUL the sender sent.
    expect(evaluated.emailBody).toBe(`Backup log follows:\n${ZIP_TEXT}`);
    expect(evaluated.emailSubject).toBe("Nightly backup\u0000 completed");
    expect(evaluated.emailReceivedAt).toBeInstanceOf(Date);
    expect(evaluated.monitorId).toBeInstanceOf(ObjectID);
  });

  it("stores the dates as the JSON strings the driver always wrote", async () => {
    await processIncomingEmailFromQueue(emailJob());

    const stored: JSONObject = persistedEmail();
    const evaluated: IncomingEmailMonitorRequest = (
      monitorResource.mock.calls as unknown as Array<Array<unknown>>
    )[0]![0] as IncomingEmailMonitorRequest;

    expect(stored["emailReceivedAt"]).toBe(
      evaluated.emailReceivedAt.toISOString(),
    );
    expect(stored["monitorId"]).toEqual(
      JSON.parse(JSON.stringify(new ObjectID(MONITOR_ID))),
    );
  });

  it("writes an email with nothing to replace exactly as before", async () => {
    await processIncomingEmailFromQueue(
      emailJob({
        emailSubject: "Nightly backup completed",
        emailBody: "Backup finished in 42 minutes. 0 errors.",
        emailBodyHtml: "<p>Backup finished.</p>",
        emailHeaders: { "X-Backup-Run": "run-42" },
        attachments: [],
      }),
    );

    const evaluated: IncomingEmailMonitorRequest = (
      monitorResource.mock.calls as unknown as Array<Array<unknown>>
    )[0]![0] as IncomingEmailMonitorRequest;

    // The driver stringifies the value it is given; same JSON either way.
    expect(JSON.stringify(persistedEmail())).toBe(JSON.stringify(evaluated));
  });
});

describe("A monitor test run whose response held NUL", () => {
  type MonitorTestJobFunction = (
    probeResponse: ProbeMonitorResponse,
  ) => ProbeIngestJobData;

  /*
   * The shape the probe ingest API enqueues for a "test monitor" run: the
   * probe that sent the result, as it authenticated, beside the result.
   */
  const monitorTestJob: MonitorTestJobFunction = (
    probeResponse: ProbeMonitorResponse,
  ): ProbeIngestJobData => {
    return {
      jobType: "monitor-test",
      testId: TEST_ID,
      ingestionTimestamp: new Date("2026-10-06T10:00:00.000Z"),
      probeMonitorResponse: {
        probeId: PROBE_ID,
        probeMonitorResponse: JSONFunctions.serialize(
          probeResponse as unknown as JSONObject,
        ),
      },
    };
  };

  const probeResponse: ProbeMonitorResponse = {
    projectId: new ObjectID(PROJECT_ID),
    monitorId: new ObjectID(MONITOR_ID),
    monitorStepId: new ObjectID(STEP_ID),
    probeId: new ObjectID(PROBE_ID),
    isOnline: true,
    responseCode: 200,
    responseBody: ZIP_TEXT,
    responseHeaders: { "content-type": "application/zip" },
    failureCause: "",
    monitoredAt: new Date("2026-10-06T09:59:59.000Z"),
  } as unknown as ProbeMonitorResponse;

  it("merges a storable copy into MonitorTest.monitorStepProbeResponse", async () => {
    await expect(
      processProbeFromQueue(monitorTestJob(probeResponse)),
    ).resolves.toBeUndefined();

    expect(mergeStepProbeResponse).toHaveBeenCalledTimes(1);

    const input: {
      testId: ObjectID;
      probeId: ObjectID;
      monitorStepProbeResponse: MonitorStepProbeResponse;
    } = (
      mergeStepProbeResponse.mock.calls as unknown as Array<
        Array<{
          testId: ObjectID;
          probeId: ObjectID;
          monitorStepProbeResponse: MonitorStepProbeResponse;
        }>
      >
    )[0]![0]!;

    expect(input.testId.toString()).toBe(TEST_ID);
    // Written only on a test handed to the probe that reported it.
    expect(input.probeId.toString()).toBe(PROBE_ID);

    const stored: ProbeMonitorResponse = input.monitorStepProbeResponse[
      STEP_ID
    ] as ProbeMonitorResponse;

    expect(stored.responseBody).toBe(STORED_ZIP_TEXT);
    expect(stored.responseCode).toBe(200);
    expect(stored.monitoredAt).toBeInstanceOf(Date);
    expect(jsonbWouldRefuse(input.monitorStepProbeResponse)).toBe(false);
  });

  it("does not evaluate a test run as a check result", async () => {
    await processProbeFromQueue(monitorTestJob(probeResponse));

    expect(monitorResource).not.toHaveBeenCalled();
  });

  /*
   * A test's result is read by everyone who can read the project's
   * monitors, Viewer included, for the two days the test is kept
   * (#6341). The probe ran it with the monitor secrets filled in and
   * echoes the destination it used.
   */
  it("keeps the result masked, with the destination the test was written with", async () => {
    const step: MonitorStep = new MonitorStep();
    step.id = new ObjectID(STEP_ID);
    step.data!.monitorDestination = URL.fromString(
      "https://api.acme.example/health?tenant={{monitorSecrets.Tenant}}",
    );

    const monitorSteps: MonitorSteps = new MonitorSteps();
    monitorSteps.data = {
      monitorStepsInstanceArray: [step],
      defaultMonitorStatusId: undefined,
    };

    const monitorTest: MonitorTest = new MonitorTest();
    monitorTest.monitorSteps = monitorSteps;

    findTestById.mockImplementation(() => {
      return Promise.resolve(monitorTest);
    });

    await processProbeFromQueue(
      monitorTestJob({
        ...probeResponse,
        monitorDestination: URL.fromString(
          "https://api.acme.example/health?tenant=acme-prod-7781",
        ),
        responseBody: JSON.stringify({
          status: "ok",
          owner: { email: "jane@acme.example", phone: "+1 555 0100" },
        }),
        responseHeaders: {
          "content-type": "application/json",
          "set-cookie": "sid=abc",
        },
        failureCause: "retried after token=abc123 expired",
      } as unknown as ProbeMonitorResponse),
    );

    // The test's own steps, read as OneUptime reads them.
    const read: { id: ObjectID; select: JSONObject; props: JSONObject } = (
      findTestById.mock.calls as unknown as Array<
        Array<{ id: ObjectID; select: JSONObject; props: JSONObject }>
      >
    )[0]![0]!;

    expect(read.id.toString()).toBe(TEST_ID);
    /*
     * Its steps, and what judging the answer by its criteria takes
     * (#7074): the type, the project, the monitor it is of and the probe
     * it was handed to.
     */
    expect(read.select).toEqual({
      monitorSteps: true,
      monitorType: true,
      projectId: true,
      monitorId: true,
      probeId: true,
    });
    expect(read.props).toEqual({ isRoot: true });

    const stored: JSONObject = (
      (
        mergeStepProbeResponse.mock.calls as unknown as Array<
          Array<{ monitorStepProbeResponse: MonitorStepProbeResponse }>
        >
      )[0]![0]!.monitorStepProbeResponse as unknown as JSONObject
    )[STEP_ID] as JSONObject;

    expect(stored["monitorDestination"]).toBe(
      "https://api.acme.example/health?tenant={{monitorSecrets.Tenant}}",
    );
    expect(stored["responseBody"]).toBe(
      '{"status":"ok","owner":{"email":"[REDACTED]","phone":"[REDACTED]"}}',
    );
    expect(stored["responseHeaders"]).toEqual({
      "content-type": "application/json",
      "set-cookie": "[REDACTED]",
    });
    expect(stored["failureCause"]).toBe(
      "retried after token=[REDACTED] expired",
    );
    expect(stored["responseCode"]).toBe(200);
    expect(JSON.stringify(stored)).not.toContain("acme-prod-7781");
  });

  /*
   * #7074: the result says which criteria the answer matched and what
   * would follow. The answer is judged as the monitor's checks are, by its
   * criteria as the test was written, and the evaluation is kept with the
   * result - masked by the same rules, as a monitor's logs keep theirs.
   */
  type StepsWithCriteriaFunction = () => {
    monitorSteps: MonitorSteps;
    offlineCriteriaId: string;
  };

  const websiteStepsDownOn500: StepsWithCriteriaFunction = (): {
    monitorSteps: MonitorSteps;
    offlineCriteriaId: string;
  } => {
    const step: MonitorStep = MonitorStep.getDefaultMonitorStep({
      monitorName: "Acme API",
      monitorType: MonitorType.Website,
      onlineMonitorStatusId: ObjectID.generate(),
      offlineMonitorStatusId: ObjectID.generate(),
      defaultIncidentSeverityId: ObjectID.generate(),
      defaultAlertSeverityId: ObjectID.generate(),
    });
    step.id = new ObjectID(STEP_ID);

    const monitorSteps: MonitorSteps = new MonitorSteps();
    monitorSteps.data = {
      monitorStepsInstanceArray: [step],
      defaultMonitorStatusId: undefined,
    };

    const offline: MonitorCriteriaInstance | undefined = (
      step.data?.monitorCriteria.data?.monitorCriteriaInstanceArray || []
    ).find((instance: MonitorCriteriaInstance) => {
      return instance.data?.createIncidents === true;
    });

    return { monitorSteps, offlineCriteriaId: offline!.data!.id };
  };

  const handedTest: (
    monitorSteps: MonitorSteps,
    probeId: string,
  ) => MonitorTest = (
    monitorSteps: MonitorSteps,
    probeId: string,
  ): MonitorTest => {
    return Object.assign(new MonitorTest(), {
      _id: TEST_ID,
      projectId: new ObjectID(PROJECT_ID),
      monitorType: MonitorType.Website,
      monitorSteps: monitorSteps,
      probeId: new ObjectID(probeId),
    });
  };

  const storedStep: () => JSONObject = (): JSONObject => {
    return (
      (
        mergeStepProbeResponse.mock.calls as unknown as Array<
          Array<{ monitorStepProbeResponse: MonitorStepProbeResponse }>
        >
      )[0]![0]!.monitorStepProbeResponse as unknown as JSONObject
    )[STEP_ID] as JSONObject;
  };

  it("keeps how its criteria judged the answer, the criteria it matched among them", async () => {
    const { monitorSteps, offlineCriteriaId } = websiteStepsDownOn500();

    findTestById.mockImplementation(() => {
      return Promise.resolve(handedTest(monitorSteps, PROBE_ID));
    });

    await processProbeFromQueue(
      monitorTestJob({
        ...probeResponse,
        isOnline: false,
        responseCode: 503,
        responseBody: "upstream down, token=abc123",
        failureCause: "Server returned 503",
      } as unknown as ProbeMonitorResponse),
    );

    const evaluation: JSONObject = storedStep()[
      "evaluationSummary"
    ] as JSONObject;

    expect(evaluation).toBeDefined();

    const met: Array<JSONObject> = (
      evaluation["criteriaResults"] as Array<JSONObject>
    ).filter((result: JSONObject) => {
      return result["met"] === true;
    });

    expect(
      met.map((result: JSONObject) => {
        return result["criteriaId"];
      }),
    ).toEqual([offlineCriteriaId]);
    // Judged, never acted on: no check of the monitor's was evaluated.
    expect(monitorResource).not.toHaveBeenCalled();
    // The evaluation's own words are masked as the result's are.
    expect(JSON.stringify(evaluation)).not.toContain("abc123");
  });

  it("a test handed to another probe is not judged, and is refused as before", async () => {
    const { monitorSteps } = websiteStepsDownOn500();

    findTestById.mockImplementation(() => {
      return Promise.resolve(
        handedTest(monitorSteps, "55555555-5555-4555-8555-555555555555"),
      );
    });
    mergeStepProbeResponse.mockResolvedValue(false as never);

    await expect(
      processProbeFromQueue(monitorTestJob(probeResponse)),
    ).rejects.toThrow();

    expect(storedStep()["evaluationSummary"]).toBeUndefined();
  });
});
