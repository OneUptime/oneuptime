import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseService from "../../../Server/Services/DatabaseService";
import IncidentEpisodePublicNoteService from "../../../Server/Services/IncidentEpisodePublicNoteService";
import IncidentPublicNoteService from "../../../Server/Services/IncidentPublicNoteService";
import MonitorStatusTimelineService from "../../../Server/Services/MonitorStatusTimelineService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import ScheduledMaintenancePublicNoteService from "../../../Server/Services/ScheduledMaintenancePublicNoteService";
import PublicNoteApprovalEngine from "../../../Server/Utils/Notes/PublicNoteApprovalEngine";
import WorkflowListeners from "../../../Server/Utils/Workflow/WorkflowListeners";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../Utils/API";
import type { SpyInstance } from "jest-mock";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

jest.mock("../../../Server/Utils/Logger");

/*
 * A SERVICE'S OWN onTriggerWorkflow HANDS ON WHAT ITS WRITE ASKED (#12195).
 *
 * An update or a delete asks once for all its rows whether a workflow
 * listens and which rows are private (DatabaseService.getWorkflowEventsOfRows)
 * and hands each row's answer to onTriggerWorkflow, which then asks nothing
 * more. A delete asks before its DELETE: its rows are gone after it. A
 * service whose own onTriggerWorkflow - a test page's run, a public note not
 * yet published, a monitor's switch row - called DatabaseService's without
 * the answer made it ask again, row by row, and for a delete, once the rows
 * were gone: a deleted public note of a private incident read as nothing,
 * not private, and its On Delete went to the project's workflows.
 *
 *   - read from the syntax trees of the server's code: every override of
 *     onTriggerWorkflow takes the answer, and hands it to DatabaseService's;
 *   - and each of them, handed a private row's answer, posts nothing and
 *     asks nothing more; handed another's, posts its event.
 */

// packages/Common/Tests/Server/Services -> packages/Common/Server.
const SERVER_DIRECTORY: string = path.resolve(__dirname, "../../../Server");

const PROJECT_ID: ObjectID = new ObjectID(
  "6ba7b810-9dad-41d1-80b4-00c04fd4b600",
);
const RECORD_ID: ObjectID = new ObjectID(
  "6ba7b810-9dad-41d1-80b4-00c04fd4b601",
);

interface Override {
  file: string;
  className: string;
  // The method's parameters, by name.
  parameters: Array<string>;
  // Each call of DatabaseService's in it: its arguments, as written.
  superCalls: Array<Array<string>>;
}

function typeScriptFilesIn(directory: string): Array<string> {
  return fs
    .readdirSync(directory, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const full: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        return entry.name === "node_modules" ? [] : typeScriptFilesIn(full);
      }

      return entry.name.endsWith(".ts") && !entry.name.endsWith(".d.ts")
        ? [full]
        : [];
    });
}

function superCallsIn(node: ts.Node): Array<Array<string>> {
  const calls: Array<Array<string>> = [];

  const visit: (child: ts.Node) => void = (child: ts.Node): void => {
    if (
      ts.isCallExpression(child) &&
      ts.isPropertyAccessExpression(child.expression) &&
      child.expression.expression.kind === ts.SyntaxKind.SuperKeyword &&
      child.expression.name.text === "onTriggerWorkflow"
    ) {
      calls.push(
        child.arguments.map((argument: ts.Expression): string => {
          return argument.getText();
        }),
      );
    }

    ts.forEachChild(child, visit);
  };

  visit(node);

  return calls;
}

function onTriggerWorkflowMethodsIn(file: string): Array<Override> {
  const text: string = fs.readFileSync(file, "utf8");

  if (!text.includes("onTriggerWorkflow")) {
    return [];
  }

  const source: ts.SourceFile = ts.createSourceFile(
    file,
    text,
    ts.ScriptTarget.Latest,
    true,
  );
  const methods: Array<Override> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isClassDeclaration(node)) {
      for (const member of node.members) {
        if (
          ts.isMethodDeclaration(member) &&
          ts.isIdentifier(member.name) &&
          member.name.text === "onTriggerWorkflow" &&
          member.body
        ) {
          methods.push({
            file: path.relative(SERVER_DIRECTORY, file),
            className: node.name?.text || "",
            parameters: member.parameters.map(
              (parameter: ts.ParameterDeclaration): string => {
                return parameter.name.getText();
              },
            ),
            superCalls: superCallsIn(member.body),
          });
        }
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return methods;
}

describe("every override of onTriggerWorkflow, read from the server's code", () => {
  const methods: Array<Override> = typeScriptFilesIn(SERVER_DIRECTORY).flatMap(
    onTriggerWorkflowMethodsIn,
  );
  const base: Override | undefined = methods.find((method: Override) => {
    return method.file === path.join("Services", "DatabaseService.ts");
  });
  const overrides: Array<Override> = methods.filter((method: Override) => {
    return method !== base;
  });

  test("DatabaseService's takes what a write asked, last", () => {
    expect(base?.parameters).toEqual([
      "id",
      "projectId",
      "triggerType",
      "miscData",
      "options",
    ]);
  });

  test("the overrides are found: a test page's run, the public notes, a monitor's status events", () => {
    expect(
      overrides
        .map((method: Override): string => {
          return method.file;
        })
        .sort(),
    ).toEqual(
      expect.arrayContaining([
        path.join("Services", "IncidentEpisodePublicNoteService.ts"),
        path.join("Services", "IncidentPublicNoteService.ts"),
        path.join("Services", "MonitorStatusTimelineService.ts"),
        path.join("Services", "OnCallDutyPolicyExecutionLogService.ts"),
        path.join("Services", "ScheduledMaintenancePublicNoteService.ts"),
      ]),
    );
  });

  test("each takes what its write asked and hands it to DatabaseService's, in every call of it", () => {
    expect(
      overrides.map((method: Override) => {
        return {
          file: method.file,
          takesIt: method.parameters.length === 5,
          calls: method.superCalls.map((call: Array<string>): string => {
            return call.length === 5 && call[4] === method.parameters[4]
              ? "hands it on"
              : `drops it: (${call.join(", ")})`;
          }),
        };
      }),
    ).toEqual(
      overrides.map((method: Override) => {
        return {
          file: method.file,
          takesIt: true,
          // One that never calls DatabaseService's posts nothing at all.
          calls:
            method.superCalls.length > 0
              ? method.superCalls.map((): string => {
                  return "hands it on";
                })
              : ["hands it on"],
        };
      }),
    );
  });
});

type AnyService = DatabaseService<BaseModel>;

const SERVICES: Array<[string, AnyService]> = [
  ["a test page's run", OnCallDutyPolicyExecutionLogService],
  ["an incident's public note", IncidentPublicNoteService],
  ["an episode's public note", IncidentEpisodePublicNoteService],
  [
    "a scheduled maintenance's public note",
    ScheduledMaintenancePublicNoteService,
  ],
  ["a monitor's status event", MonitorStatusTimelineService],
] as unknown as Array<[string, AnyService]>;

describe.each(SERVICES)(
  "%s, handed what its delete asked",
  (_name: string, service: AnyService) => {
    let posted: Array<string> = [];
    let lookups: SpyInstance<typeof WorkflowListeners.isAnyListening>;
    let privacyReads: SpyInstance<AnyService["getPrivateRecordIds"]>;
    let runReads: SpyInstance<AnyService["findOneById"]>;

    beforeEach(() => {
      posted = [];

      jest.spyOn(API, "post").mockImplementation((async (options: {
        url: { route: { toString: () => string } };
        data: { data: { _id: string } };
      }) => {
        const route: Array<string> = options.url.route
          .toString()
          .split("/")
          .filter((segment: string): boolean => {
            return segment.length > 0;
          });

        posted.push(`${route.slice(-1)[0]} ${options.data.data._id}`);

        return {};
      }) as never);

      lookups = jest
        .spyOn(WorkflowListeners, "isAnyListening")
        .mockResolvedValue(true as never);
      privacyReads = jest
        .spyOn(service, "getPrivateRecordIds")
        .mockResolvedValue(new Set<string>() as never);
      // A deleted row is not there to read.
      runReads = jest
        .spyOn(service, "findOneById")
        .mockResolvedValue(null as never);
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("a row that was private: posts nothing, and asks nothing more", async () => {
      await service.onTriggerWorkflow(
        RECORD_ID,
        PROJECT_ID,
        "on-delete",
        undefined,
        {
          isListenedTo: true,
          precomputedPrivacy: { isPrivate: true },
        },
      );

      expect(posted).toEqual([]);
      expect(lookups).not.toHaveBeenCalled();
      expect(privacyReads).not.toHaveBeenCalled();
    });

    test("a row that was not: posts its On Delete, and asks nothing more", async () => {
      await service.onTriggerWorkflow(
        RECORD_ID,
        PROJECT_ID,
        "on-delete",
        undefined,
        {
          isListenedTo: true,
          precomputedPrivacy: { isPrivate: false },
        },
      );

      expect(posted).toEqual([`on-delete ${RECORD_ID.toString()}`]);
      expect(lookups).not.toHaveBeenCalled();
      expect(privacyReads).not.toHaveBeenCalled();
      // Nor reads the row it is about, which is gone.
      expect(runReads).not.toHaveBeenCalled();
    });

    test("a row of a project no workflow listens to: posts nothing, and asks nothing more", async () => {
      await service.onTriggerWorkflow(
        RECORD_ID,
        PROJECT_ID,
        "on-delete",
        undefined,
        {
          isListenedTo: false,
        },
      );

      expect(posted).toEqual([]);
      expect(lookups).not.toHaveBeenCalled();
      expect(privacyReads).not.toHaveBeenCalled();
    });

    test("handed nothing, asks both itself, as before", async () => {
      await service.onTriggerWorkflow(RECORD_ID, PROJECT_ID, "on-delete");

      expect(lookups).toHaveBeenCalledTimes(1);
      expect(privacyReads).toHaveBeenCalledTimes(1);
      expect(posted).toEqual([`on-delete ${RECORD_ID.toString()}`]);
    });
  },
);

describe("a public note's update, handed what it asked", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each([
    ["an incident's", IncidentPublicNoteService],
    ["an episode's", IncidentEpisodePublicNoteService],
    ["a scheduled maintenance's", ScheduledMaintenancePublicNoteService],
  ] as unknown as Array<[string, AnyService]>)(
    "%s, once it is published, hands it on: a private one's posts nothing",
    async (_name: string, service: AnyService) => {
      const post: ReturnType<typeof jest.spyOn> = jest
        .spyOn(API, "post")
        .mockResolvedValue({} as never);
      const lookups: SpyInstance<typeof WorkflowListeners.isAnyListening> = jest
        .spyOn(WorkflowListeners, "isAnyListening")
        .mockResolvedValue(true as never);
      const privacyReads: SpyInstance<AnyService["getPrivateRecordIds"]> = jest
        .spyOn(service, "getPrivateRecordIds")
        .mockResolvedValue(new Set<string>() as never);

      jest
        .spyOn(PublicNoteApprovalEngine, "isPublishedNow")
        .mockResolvedValue(true as never);

      await service.onTriggerWorkflow(
        RECORD_ID,
        PROJECT_ID,
        "on-update",
        { updatedFields: { note: "Payroll export fixed." } },
        { isListenedTo: true, precomputedPrivacy: { isPrivate: true } },
      );

      expect(post).not.toHaveBeenCalled();
      expect(lookups).not.toHaveBeenCalled();
      expect(privacyReads).not.toHaveBeenCalled();
    },
  );
});

describe("a test page's run", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("deleted, is not read: its On Delete was never held back, as a deleted run reads as nothing", async () => {
    const runReads: SpyInstance<
      typeof OnCallDutyPolicyExecutionLogService.findOneById
    > = jest
      .spyOn(OnCallDutyPolicyExecutionLogService, "findOneById")
      .mockResolvedValue(null as never);
    const base: SpyInstance<AnyService["onTriggerWorkflow"]> = jest
      .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
      .mockResolvedValue(undefined as never);

    await OnCallDutyPolicyExecutionLogService.onTriggerWorkflow(
      RECORD_ID,
      PROJECT_ID,
      "on-delete",
      undefined,
      { isListenedTo: true, precomputedPrivacy: { isPrivate: false } },
    );

    expect(runReads).not.toHaveBeenCalled();
    expect(base.mock.calls).toEqual([
      [
        RECORD_ID,
        PROJECT_ID,
        "on-delete",
        undefined,
        { isListenedTo: true, precomputedPrivacy: { isPrivate: false } },
      ],
    ]);
  });
});
