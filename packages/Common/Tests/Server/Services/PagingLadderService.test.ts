import AlertSeverityService from "../../../Server/Services/AlertSeverityService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import IncidentSeverityService from "../../../Server/Services/IncidentSeverityService";
import PagingLadderService, {
  PAGING_LADDER_ADMIN_WRITE_PERMISSIONS,
  PAGING_LADDER_DEFAULT_FAILED_MESSAGE,
  PAGING_LADDER_DEFAULT_NOT_ALLOWED_MESSAGE,
  PAGING_LADDER_METHOD_NOT_USABLE_MESSAGE,
  PAGING_LADDER_NOT_ALLOWED_MESSAGE,
  PAGING_LADDER_NO_DEFAULT_MESSAGE,
  PagingLadderSaveResult,
} from "../../../Server/Services/PagingLadderService";
import ProjectService from "../../../Server/Services/ProjectService";
import Project from "../../../Models/DatabaseModels/Project";
import {
  PAGING_LADDER_DEFAULT_SKIPPED_MESSAGE,
  PagingLadderDefaultMemberResult,
  PagingLadderDefaultOutcome,
  PagingLadderDefaultStep,
  PagingLadderMethodReference,
} from "../../../Types/NotificationRule/PagingLadderDefault";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import UserCallService from "../../../Server/Services/UserCallService";
import UserEmailService from "../../../Server/Services/UserEmailService";
import UserMattermostService from "../../../Server/Services/UserMattermostService";
import UserMicrosoftTeamsService from "../../../Server/Services/UserMicrosoftTeamsService";
import UserNotificationRuleAdminService from "../../../Server/Services/UserNotificationRuleAdminService";
import UserNotificationRuleService from "../../../Server/Services/UserNotificationRuleService";
import UserPushService from "../../../Server/Services/UserPushService";
import UserSlackService from "../../../Server/Services/UserSlackService";
import UserSmsService from "../../../Server/Services/UserSmsService";
import UserTelegramService from "../../../Server/Services/UserTelegramService";
import UserWebhookService from "../../../Server/Services/UserWebhookService";
import UserWhatsAppService from "../../../Server/Services/UserWhatsAppService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import UserNotificationRule from "../../../Models/DatabaseModels/UserNotificationRule";
import AuditLogAction from "../../../Types/AuditLog/AuditLogAction";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import {
  PagingLadderCell,
  PagingLadderRule,
  getPagingLadderCells,
  normalizePagingLadderSteps,
  readPagingId,
  readPagingLadder,
} from "../../../Types/NotificationRule/PagingLadder";
import PushNotificationLevel from "../../../Types/NotificationRule/PushNotificationLevel";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * Saving a ladder (#6820): the server plans the rows from what the database
 * holds and writes them as OneUptime, after asking the questions the rule
 * service's hooks ask one write at a time. These tests stand a database up
 * in memory - severities, rules and methods - and check what is written,
 * who may write it, and that an admin's change tells the member once.
 */

const PROJECT: ObjectID = new ObjectID("10000000-0000-4000-8000-000000000001");
const ANA: ObjectID = new ObjectID("10000000-0000-4000-8000-0000000000a1");
const BOB: ObjectID = new ObjectID("10000000-0000-4000-8000-0000000000b1");

const CRITICAL: string = "20000000-0000-4000-8000-000000000001";
const MINOR: string = "20000000-0000-4000-8000-000000000002";
const ARCHIVED: string = "20000000-0000-4000-8000-000000000003";
const ALERT_HIGH: string = "20000000-0000-4000-8000-000000000004";

const ANA_EMAIL: string = "30000000-0000-4000-8000-000000000001";
const ANA_SMS: string = "30000000-0000-4000-8000-000000000002";
const ANA_CALL: string = "30000000-0000-4000-8000-000000000003";
const ANA_PUSH: string = "30000000-0000-4000-8000-000000000004";
const ANA_UNVERIFIED_SMS: string = "30000000-0000-4000-8000-000000000005";
const BOB_SMS: string = "30000000-0000-4000-8000-0000000000b2";

interface MethodRow {
  _id: string;
  userId: string;
  projectId: string;
  isVerified: boolean;
  // A number an administrator added for its owner (#11265).
  isAddedByAdmin?: boolean;
}

// What the server's policy answers: may numbers admins added be paged unverified?
let policySpy: jest.SpyInstance;

// The methods table by table: what each findBy answers.
let methodRows: Record<string, Array<MethodRow>> = {};

let rules: Array<UserNotificationRule> = [];
let severities: {
  incident: Array<IncidentSeverity>;
  alert: Array<AlertSeverity>;
};

let createSpy: jest.SpyInstance;
let updateSpy: jest.SpyInstance;
let deleteSpy: jest.SpyInstance;
let auditSpy: jest.SpyInstance;
let memberSpy: jest.SpyInstance;
let ownershipSpy: jest.SpyInstance;

let createdCounter: number = 0;

const incidentSeverity: (
  id: string,
  name: string,
  isArchived?: boolean,
) => IncidentSeverity = (
  id: string,
  name: string,
  isArchived?: boolean,
): IncidentSeverity => {
  const severity: IncidentSeverity = new IncidentSeverity(new ObjectID(id));
  severity.name = name;
  severity.isArchived = Boolean(isArchived);
  return severity;
};

const alertSeverity: (id: string, name: string) => AlertSeverity = (
  id: string,
  name: string,
): AlertSeverity => {
  const severity: AlertSeverity = new AlertSeverity(new ObjectID(id));
  severity.name = name;
  severity.isArchived = false;
  return severity;
};

const cells: () => Array<PagingLadderCell> = (): Array<PagingLadderCell> => {
  return getPagingLadderCells({
    incidentSeverities: severities.incident,
    alertSeverities: severities.alert,
  });
};

let ruleCounter: number = 0;

const rule: (data: {
  cell: PagingLadderCell;
  userId?: ObjectID;
  column: string;
  methodId: string;
  wait?: number;
}) => UserNotificationRule = (data: {
  cell: PagingLadderCell;
  userId?: ObjectID;
  column: string;
  methodId: string;
  wait?: number;
}): UserNotificationRule => {
  ruleCounter++;
  const row: UserNotificationRule = new UserNotificationRule(
    new ObjectID(
      `40000000-0000-4000-8000-${String(ruleCounter).padStart(12, "0")}`,
    ),
  );
  row.projectId = PROJECT;
  row.userId = data.userId || ANA;
  row.ruleType = data.cell.ruleType;
  row.setColumnValue(
    data.cell.severityColumn,
    new ObjectID(data.cell.severityId),
  );
  row.setColumnValue(data.column, new ObjectID(data.methodId));
  row.notifyAfterMinutes = data.wait ?? 0;
  row.isOptOut = false;
  row.pushNotificationLevel = PushNotificationLevel.Critical;
  row.repeatEveryMinutes = 0;
  return row;
};

// Ana's defaults: email, SMS and call, at once, in every live card.
const anasDefaults: () => Array<UserNotificationRule> =
  (): Array<UserNotificationRule> => {
    const rows: Array<UserNotificationRule> = [];

    for (const cell of cells()) {
      if (cell.isArchived) {
        continue;
      }

      rows.push(
        rule({ cell: cell, column: "userEmailId", methodId: ANA_EMAIL }),
      );
      rows.push(rule({ cell: cell, column: "userSmsId", methodId: ANA_SMS }));
      rows.push(rule({ cell: cell, column: "userCallId", methodId: ANA_CALL }));
    }

    return rows;
  };

const queryMatches: (
  row: Record<string, unknown>,
  query: Record<string, unknown>,
) => boolean = (
  row: Record<string, unknown>,
  query: Record<string, unknown>,
): boolean => {
  for (const [key, value] of Object.entries(query)) {
    if (typeof value === "boolean") {
      if (row[key] !== value) {
        return false;
      }

      continue;
    }

    if (readPagingId(row[key]) !== readPagingId(value)) {
      return false;
    }
  }

  return true;
};

const mockMethodTable: (service: { findBy: unknown }, table: string) => void = (
  service: { findBy: unknown },
  table: string,
): void => {
  jest
    .spyOn(service as { findBy: () => Promise<unknown> }, "findBy")
    .mockImplementation((async (findBy: {
      query: Record<string, unknown>;
      select?: Record<string, unknown>;
    }): Promise<Array<Record<string, unknown>>> => {
      return (methodRows[table] || [])
        .filter((row: MethodRow): boolean => {
          return queryMatches(
            row as unknown as Record<string, unknown>,
            findBy.query,
          );
        })
        .map((row: MethodRow): Record<string, unknown> => {
          // Only the columns it selected, as the database answers.
          const answer: Record<string, unknown> = {
            id: new ObjectID(row._id),
          };

          if (findBy.select?.["isVerified"]) {
            answer["isVerified"] = row.isVerified;
          }

          if (findBy.select?.["isAddedByAdmin"]) {
            answer["isAddedByAdmin"] = Boolean(row.isAddedByAdmin);
          }

          return answer;
        });
    }) as never);
};

const anaProps: DatabaseCommonInteractionProps = {
  userId: ANA,
  tenantId: PROJECT,
};

// Bob, holding a permission: a member's own rules are his to change only with one.
const bobProps: (
  permissions: Array<Permission>,
) => DatabaseCommonInteractionProps = (
  permissions: Array<Permission>,
): DatabaseCommonInteractionProps => {
  return {
    userId: BOB,
    tenantId: PROJECT,
    userTenantAccessPermission: {
      [PROJECT.toString()]: {
        projectId: PROJECT,
        permissions: permissions.map((permission: Permission) => {
          return {
            permission: permission,
            labelIds: [],
            isBlockPermission: false,
          };
        }),
        isBlockPermission: false,
      } as unknown as UserTenantAccessPermission,
    },
  };
};

const save: (data: {
  steps: unknown;
  keepCards?: unknown;
  target?: ObjectID;
  props?: DatabaseCommonInteractionProps;
}) => Promise<PagingLadderSaveResult> = (data: {
  steps: unknown;
  keepCards?: unknown;
  target?: ObjectID;
  props?: DatabaseCommonInteractionProps;
}): Promise<PagingLadderSaveResult> => {
  return PagingLadderService.applyLadder({
    projectId: PROJECT,
    targetUserId: data.target || ANA,
    steps: data.steps,
    keepCards: data.keepCards,
    props: data.props || anaProps,
  });
};

const createdRules: () => Array<UserNotificationRule> =
  (): Array<UserNotificationRule> => {
    return createSpy.mock.calls.map(
      (call: Array<unknown>): UserNotificationRule => {
        return (call[0] as CreateBy<UserNotificationRule>).data;
      },
    );
  };

// The rules as they stand after the writes the service made.
const rulesAfterSave: () => Array<PagingLadderRule> =
  (): Array<PagingLadderRule> => {
    const deleted: Set<string> = new Set<string>(
      deleteSpy.mock.calls.map((call: Array<unknown>): string => {
        return readPagingId((call[0] as { id: ObjectID }).id);
      }),
    );

    const after: Array<PagingLadderRule> = rules
      .filter((row: UserNotificationRule): boolean => {
        return !deleted.has(readPagingId(row.id));
      })
      .map((row: UserNotificationRule): PagingLadderRule => {
        const update: { data: Record<string, unknown> } | undefined =
          updateSpy.mock.calls
            .map((call: Array<unknown>) => {
              return call[0] as { id: ObjectID; data: Record<string, unknown> };
            })
            .find((call: { id: ObjectID }) => {
              return readPagingId(call.id) === readPagingId(row.id);
            });

        return {
          ...(row as unknown as PagingLadderRule),
          _id: readPagingId(row.id),
          ruleType: row.ruleType,
          incidentSeverityId: row.incidentSeverityId,
          alertSeverityId: row.alertSeverityId,
          userEmailId: row.userEmailId,
          userSmsId: row.userSmsId,
          userCallId: row.userCallId,
          userPushId: row.userPushId,
          notifyAfterMinutes: row.notifyAfterMinutes,
          isOptOut: row.isOptOut,
          pushNotificationLevel: row.pushNotificationLevel,
          repeatEveryMinutes: row.repeatEveryMinutes,
          ...(update ? update.data : {}),
        } as PagingLadderRule;
      });

    for (const created of createdRules()) {
      after.push({
        _id: `created-${after.length}`,
        ruleType: created.ruleType,
        incidentSeverityId: created.incidentSeverityId,
        alertSeverityId: created.alertSeverityId,
        userEmailId: created.userEmailId,
        userSmsId: created.userSmsId,
        userCallId: created.userCallId,
        userPushId: created.userPushId,
        notifyAfterMinutes: created.notifyAfterMinutes,
        pushNotificationLevel: created.pushNotificationLevel || "Critical",
        repeatEveryMinutes: created.repeatEveryMinutes,
      } as PagingLadderRule);
    }

    return after;
  };

const PUSH_SMS_CALL: Array<Record<string, unknown>> = [
  { methodColumn: "userPushId", methodId: ANA_PUSH, notifyAfterMinutes: 0 },
  { methodColumn: "userSmsId", methodId: ANA_SMS, notifyAfterMinutes: 0 },
  { methodColumn: "userCallId", methodId: ANA_CALL, notifyAfterMinutes: 5 },
];

beforeEach(() => {
  jest.restoreAllMocks();
  createdCounter = 0;
  ruleCounter = 0;

  severities = {
    incident: [
      incidentSeverity(CRITICAL, "Critical Incident"),
      incidentSeverity(MINOR, "Minor Incident"),
      incidentSeverity(ARCHIVED, "[DONOTUSE] Sev 4", true),
    ],
    alert: [alertSeverity(ALERT_HIGH, "High")],
  };

  methodRows = {
    email: [
      {
        _id: ANA_EMAIL,
        userId: ANA.toString(),
        projectId: PROJECT.toString(),
        isVerified: true,
      },
    ],
    sms: [
      {
        _id: ANA_SMS,
        userId: ANA.toString(),
        projectId: PROJECT.toString(),
        isVerified: true,
      },
      {
        _id: ANA_UNVERIFIED_SMS,
        userId: ANA.toString(),
        projectId: PROJECT.toString(),
        isVerified: false,
      },
      {
        _id: BOB_SMS,
        userId: BOB.toString(),
        projectId: PROJECT.toString(),
        isVerified: true,
      },
    ],
    call: [
      {
        _id: ANA_CALL,
        userId: ANA.toString(),
        projectId: PROJECT.toString(),
        isVerified: true,
      },
    ],
    push: [
      {
        _id: ANA_PUSH,
        userId: ANA.toString(),
        projectId: PROJECT.toString(),
        isVerified: true,
      },
    ],
  };

  rules = anasDefaults();

  jest
    .spyOn(IncidentSeverityService, "findBy")
    .mockImplementation((async () => {
      return severities.incident;
    }) as never);
  jest.spyOn(AlertSeverityService, "findBy").mockImplementation((async () => {
    return severities.alert;
  }) as never);

  jest
    .spyOn(UserNotificationRuleService, "findBy")
    .mockImplementation((async (findBy: { query: Record<string, unknown> }) => {
      return rules.filter((row: UserNotificationRule): boolean => {
        return (
          readPagingId(row.userId) === readPagingId(findBy.query["userId"]) &&
          readPagingId(row.projectId) ===
            readPagingId(findBy.query["projectId"]) &&
          row.ruleType === findBy.query["ruleType"]
        );
      });
    }) as never);

  mockMethodTable(UserEmailService, "email");
  mockMethodTable(UserSmsService, "sms");
  mockMethodTable(UserCallService, "call");
  mockMethodTable(UserPushService, "push");
  mockMethodTable(UserWhatsAppService, "whatsapp");
  mockMethodTable(UserTelegramService, "telegram");
  mockMethodTable(UserSlackService, "slack");
  mockMethodTable(UserMicrosoftTeamsService, "teams");
  mockMethodTable(UserMattermostService, "mattermost");
  mockMethodTable(UserWebhookService, "webhook");

  createSpy = jest
    .spyOn(UserNotificationRuleService, "create")
    .mockImplementation((async (createBy: CreateBy<UserNotificationRule>) => {
      createdCounter++;
      const created: UserNotificationRule = createBy.data;
      created.id = new ObjectID(
        `50000000-0000-4000-8000-${String(createdCounter).padStart(12, "0")}`,
      );
      return created;
    }) as never);
  updateSpy = jest
    .spyOn(UserNotificationRuleService, "updateOneById")
    .mockResolvedValue(undefined as never);
  deleteSpy = jest
    .spyOn(UserNotificationRuleService, "deleteOneById")
    .mockResolvedValue(1 as never);

  auditSpy = jest
    .spyOn(UserNotificationRuleAdminService, "recordAdminRuleChange")
    .mockResolvedValue(undefined as never);
  memberSpy = jest
    .spyOn(UserNotificationRuleAdminService, "assertTargetUserIsProjectMember")
    .mockResolvedValue(undefined as never);
  ownershipSpy = jest
    .spyOn(
      UserNotificationRuleAdminService,
      "assertNotificationMethodsBelongToUser",
    )
    .mockResolvedValue(undefined as never);

  // Off, as it is on OneUptime Cloud and on a server that never turned it on.
  policySpy = jest
    .spyOn(GlobalConfigService, "getAllowUnverifiedAdminPhoneNotifications")
    .mockResolvedValue(false as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("saving your own ladder", () => {
  test("push, then SMS, then a call after five minutes: the rows are the grid edited by hand", async () => {
    const result: PagingLadderSaveResult = await save({ steps: PUSH_SMS_CALL });

    // Three live incident cards and one alert card, twice (incidents and episodes): six.
    expect(result).toEqual({
      createdCount: 6,
      updatedCount: 6,
      deletedCount: 6,
      unchangedCount: 6,
    });

    const reading: ReturnType<typeof readPagingLadder> = readPagingLadder({
      cells: cells(),
      rules: rulesAfterSave(),
    });

    expect(reading.isOneLadder).toBe(true);
    expect(reading.steps).toEqual(
      normalizePagingLadderSteps(
        PUSH_SMS_CALL.map((value: Record<string, unknown>) => {
          return value as never;
        }),
      ),
    );
  });

  test("new rows are written before old ones go, and every write is OneUptime's", async () => {
    const order: Array<string> = [];

    createSpy.mockImplementation((async (
      createBy: CreateBy<UserNotificationRule>,
    ) => {
      order.push("create");
      return createBy.data;
    }) as never);
    updateSpy.mockImplementation((async () => {
      order.push("update");
    }) as never);
    deleteSpy.mockImplementation((async () => {
      order.push("delete");
      return 1;
    }) as never);

    await save({ steps: PUSH_SMS_CALL });

    expect(order.indexOf("delete")).toBeGreaterThan(
      order.lastIndexOf("create"),
    );
    expect(order.indexOf("delete")).toBeGreaterThan(
      order.lastIndexOf("update"),
    );

    for (const spy of [createSpy, updateSpy, deleteSpy]) {
      for (const call of spy.mock.calls) {
        expect(
          (call[0] as { props: DatabaseCommonInteractionProps }).props,
        ).toEqual({
          isRoot: true,
        });
      }
    }
  });

  test("each created rule is Ana's, in this project, of its card, by its step, made by her", async () => {
    await save({ steps: PUSH_SMS_CALL });

    const created: Array<UserNotificationRule> = createdRules();

    expect(created).toHaveLength(6);

    for (const row of created) {
      expect(row.projectId?.toString()).toBe(PROJECT.toString());
      expect(row.userId?.toString()).toBe(ANA.toString());
      expect(row.createdByUserId?.toString()).toBe(ANA.toString());
      expect(row.userPushId?.toString()).toBe(ANA_PUSH);
      expect(row.notifyAfterMinutes).toBe(0);
      expect(row.pushNotificationLevel).toBe(PushNotificationLevel.Critical);
      expect(row.repeatEveryMinutes).toBe(0);
    }

    expect(
      created.map((row: UserNotificationRule): string => {
        return `${row.ruleType}:${readPagingId(row.incidentSeverityId || row.alertSeverityId)}`;
      }),
    ).toEqual([
      `${NotificationRuleType.ON_CALL_EXECUTED_INCIDENT}:${CRITICAL}`,
      `${NotificationRuleType.ON_CALL_EXECUTED_INCIDENT}:${MINOR}`,
      `${NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE}:${CRITICAL}`,
      `${NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE}:${MINOR}`,
      `${NotificationRuleType.ON_CALL_EXECUTED_ALERT}:${ALERT_HIGH}`,
      `${NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE}:${ALERT_HIGH}`,
    ]);
  });

  test("the call rows are changed in place to wait five minutes; only the wait is sent", async () => {
    await save({ steps: PUSH_SMS_CALL });

    const callRowIds: Array<string> = rules
      .filter((row: UserNotificationRule): boolean => {
        return Boolean(row.userCallId);
      })
      .map((row: UserNotificationRule): string => {
        return readPagingId(row.id);
      });

    expect(
      updateSpy.mock.calls.map((call: Array<unknown>) => {
        const update: { id: ObjectID; data: unknown } = call[0] as {
          id: ObjectID;
          data: unknown;
        };
        return [readPagingId(update.id), update.data];
      }),
    ).toEqual(
      callRowIds.map((id: string) => {
        return [id, { notifyAfterMinutes: 5 }];
      }),
    );
  });

  test("the archived severity is never written", async () => {
    await save({ steps: PUSH_SMS_CALL });

    for (const row of createdRules()) {
      expect(readPagingId(row.incidentSeverityId)).not.toBe(ARCHIVED);
    }
  });

  test("saving the same ladder twice writes nothing the second time", async () => {
    rules = anasDefaults();

    const result: PagingLadderSaveResult = await save({
      steps: [
        {
          methodColumn: "userEmailId",
          methodId: ANA_EMAIL,
          notifyAfterMinutes: 0,
        },
        { methodColumn: "userSmsId", methodId: ANA_SMS, notifyAfterMinutes: 0 },
        {
          methodColumn: "userCallId",
          methodId: ANA_CALL,
          notifyAfterMinutes: 0,
        },
      ],
    });

    expect(result).toEqual({
      createdCount: 0,
      updatedCount: 0,
      deletedCount: 0,
      unchangedCount: 18,
    });
    expect(createSpy).not.toHaveBeenCalled();
    expect(updateSpy).not.toHaveBeenCalled();
    expect(deleteSpy).not.toHaveBeenCalled();
  });

  test("your own change is not an administrative one: no audit entry, no email", async () => {
    await save({ steps: PUSH_SMS_CALL });

    expect(auditSpy).not.toHaveBeenCalled();
    expect(memberSpy).not.toHaveBeenCalled();
  });

  test("every method is checked as the rule service checks it (R3)", async () => {
    await save({ steps: PUSH_SMS_CALL });

    expect(ownershipSpy).toHaveBeenCalledTimes(1);
    const call: {
      ownerUserId: ObjectID;
      references: Array<{ idColumn: string; methodId: ObjectID }>;
    } = ownershipSpy.mock.calls[0]![0] as never;

    expect(call.ownerUserId.toString()).toBe(ANA.toString());
    expect(
      call.references.map(
        (reference: { idColumn: string; methodId: ObjectID }) => {
          return `${reference.idColumn}:${reference.methodId.toString()}`;
        },
      ),
    ).toEqual([
      `userPushId:${ANA_PUSH}`,
      `userSmsId:${ANA_SMS}`,
      `userCallId:${ANA_CALL}`,
    ]);
  });
});

describe("severities that keep their own rules (#8890)", () => {
  const isOnCriticalIncidentCard: (row: {
    ruleType?: unknown;
    incidentSeverityId?: unknown;
  }) => boolean = (row: {
    ruleType?: unknown;
    incidentSeverityId?: unknown;
  }): boolean => {
    return (
      row.ruleType === NotificationRuleType.ON_CALL_EXECUTED_INCIDENT &&
      readPagingId(row.incidentSeverityId) === CRITICAL
    );
  };

  test("a kept card is neither written nor emptied; every other live card takes the ladder", async () => {
    const keptRowIds: Set<string> = new Set<string>(
      rules
        .filter((row: UserNotificationRule): boolean => {
          return isOnCriticalIncidentCard(row);
        })
        .map((row: UserNotificationRule): string => {
          return readPagingId(row.id);
        }),
    );
    expect(keptRowIds.size).toBe(3);

    const result: PagingLadderSaveResult = await save({
      steps: PUSH_SMS_CALL,
      keepCards: [
        {
          ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
          severityId: CRITICAL,
        },
      ],
    });

    // Five live cards, not six.
    expect(result).toEqual({
      createdCount: 5,
      updatedCount: 5,
      deletedCount: 5,
      unchangedCount: 5,
    });

    for (const row of createdRules()) {
      expect(isOnCriticalIncidentCard(row)).toBe(false);
    }

    const touched: Array<string> = [
      ...updateSpy.mock.calls,
      ...deleteSpy.mock.calls,
    ].map((call: Array<unknown>): string => {
      return readPagingId((call[0] as { id: ObjectID }).id);
    });

    for (const id of touched) {
      expect(keptRowIds.has(id)).toBe(false);
    }

    // Read back: one card differs, the one that kept its email, SMS and call at once.
    const reading: ReturnType<typeof readPagingLadder> = readPagingLadder({
      cells: cells(),
      rules: rulesAfterSave(),
    });

    expect(reading.isOneLadder).toBe(false);
    expect(reading.differences).toHaveLength(1);
    expect(reading.differences[0]!.cell.ruleType).toBe(
      NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
    );
    expect(reading.differences[0]!.cell.severityId).toBe(CRITICAL);
  });

  test("no kept cards is every card, as before", async () => {
    const result: PagingLadderSaveResult = await save({
      steps: PUSH_SMS_CALL,
      keepCards: [],
    });

    expect(result.createdCount).toBe(6);
  });

  test("a kept card named badly is refused, and nothing is written: it would have been overwritten", async () => {
    for (const keepCards of [
      "Critical",
      [{ ruleType: "Not a rule type", severityId: CRITICAL }],
      [{ ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT }],
      [null],
    ]) {
      await expect(
        save({ steps: PUSH_SMS_CALL, keepCards: keepCards }),
      ).rejects.toBeInstanceOf(BadDataException);
    }

    expect(createSpy).not.toHaveBeenCalled();
    expect(updateSpy).not.toHaveBeenCalled();
    expect(deleteSpy).not.toHaveBeenCalled();
  });
});

describe("what a ladder may name", () => {
  test("an unverified method is refused, and nothing is written", async () => {
    await expect(
      save({
        steps: [
          {
            methodColumn: "userSmsId",
            methodId: ANA_UNVERIFIED_SMS,
            notifyAfterMinutes: 0,
          },
        ],
      }),
    ).rejects.toThrow(
      new BadDataException(PAGING_LADDER_METHOD_NOT_USABLE_MESSAGE),
    );

    expect(createSpy).not.toHaveBeenCalled();
    expect(deleteSpy).not.toHaveBeenCalled();
  });

  test("somebody else's method is refused: a ladder cannot copy Ana's pages to Bob's phone", async () => {
    await expect(
      save({
        steps: [
          {
            methodColumn: "userSmsId",
            methodId: BOB_SMS,
            notifyAfterMinutes: 0,
          },
        ],
      }),
    ).rejects.toThrow(PAGING_LADDER_METHOD_NOT_USABLE_MESSAGE);

    expect(createSpy).not.toHaveBeenCalled();
  });

  test("a method of another project is refused", async () => {
    methodRows["sms"]!.push({
      _id: "30000000-0000-4000-8000-0000000000f1",
      userId: ANA.toString(),
      projectId: "10000000-0000-4000-8000-0000000000ff",
      isVerified: true,
    });

    await expect(
      save({
        steps: [
          {
            methodColumn: "userSmsId",
            methodId: "30000000-0000-4000-8000-0000000000f1",
            notifyAfterMinutes: 0,
          },
        ],
      }),
    ).rejects.toThrow(PAGING_LADDER_METHOD_NOT_USABLE_MESSAGE);
  });

  test("a webhook needs no verification", async () => {
    methodRows["webhook"] = [
      {
        _id: "30000000-0000-4000-8000-0000000000c1",
        userId: ANA.toString(),
        projectId: PROJECT.toString(),
        isVerified: false,
      },
    ];

    await expect(
      save({
        steps: [
          {
            methodColumn: "userWebhookId",
            methodId: "30000000-0000-4000-8000-0000000000c1",
            notifyAfterMinutes: 0,
          },
        ],
      }),
    ).resolves.toBeDefined();
  });

  test("a custom channel is the rule service's to allow (it is nobody's)", async () => {
    ownershipSpy.mockRejectedValue(
      new BadDataException("This custom channel is turned off."),
    );

    await expect(
      save({
        steps: [
          {
            methodColumn: "customNotificationChannelId",
            methodId: "30000000-0000-4000-8000-0000000000d1",
            notifyAfterMinutes: 0,
          },
        ],
      }),
    ).rejects.toThrow("This custom channel is turned off.");

    expect(createSpy).not.toHaveBeenCalled();
  });

  test("an empty ladder is refused before anything is read", async () => {
    await expect(save({ steps: [] })).rejects.toThrow(
      "A ladder needs at least one step.",
    );
    await expect(save({ steps: undefined })).rejects.toThrow(
      "A ladder needs at least one step.",
    );
    await expect(save({ steps: "push" })).rejects.toThrow(
      "A ladder needs at least one step.",
    );

    expect(UserNotificationRuleService.findBy).not.toHaveBeenCalled();
  });

  test("a step with a bad wait is refused", async () => {
    await expect(
      save({
        steps: [
          {
            methodColumn: "userSmsId",
            methodId: ANA_SMS,
            notifyAfterMinutes: -5,
          },
        ],
      }),
    ).rejects.toThrow("from 0 to 1440");
  });
});

/*
 * A number an administrator added for a member who cannot verify it yet
 * (#12627). A self-hosted server may page such a number before it is
 * verified (#11265, AdminPhoneVerificationPolicy), and a ladder may name
 * exactly what a page reaches: that number when the policy is on, and
 * nothing a page would never call.
 */
describe("a number an administrator added, not verified yet (#12627)", () => {
  const ANA_ADMIN_CALL: string = "30000000-0000-4000-8000-000000000006";
  const ANA_ADMIN_SMS: string = "30000000-0000-4000-8000-000000000007";
  const ANA_ADMIN_WHATSAPP: string = "30000000-0000-4000-8000-000000000008";

  // Email at once, then the number the admin added after five minutes.
  const EMAIL_THEN_ADMIN_CALL: Array<Record<string, unknown>> = [
    { methodColumn: "userEmailId", methodId: ANA_EMAIL, notifyAfterMinutes: 0 },
    {
      methodColumn: "userCallId",
      methodId: ANA_ADMIN_CALL,
      notifyAfterMinutes: 5,
    },
  ];

  const adminSaves: (
    steps: Array<Record<string, unknown>>,
  ) => Promise<PagingLadderSaveResult> = (
    steps: Array<Record<string, unknown>>,
  ): Promise<PagingLadderSaveResult> => {
    return save({
      steps: steps,
      target: ANA,
      props: bobProps([Permission.ProjectAdmin]),
    });
  };

  // The steps the rows page after the save, as How to Reach Me reads them.
  const ladderAfterSave: () => string = (): string => {
    const reading: ReturnType<typeof readPagingLadder> = readPagingLadder({
      cells: cells(),
      rules: rulesAfterSave(),
    });

    expect(reading.isOneLadder).toBe(true);

    return reading.steps
      .map((step: { methodId: string; notifyAfterMinutes?: number }) => {
        return `${step.methodId}@${step.notifyAfterMinutes}`;
      })
      .join(",");
  };

  beforeEach(() => {
    methodRows["call"]!.push({
      _id: ANA_ADMIN_CALL,
      userId: ANA.toString(),
      projectId: PROJECT.toString(),
      isVerified: false,
      isAddedByAdmin: true,
    });
    methodRows["sms"]!.push({
      _id: ANA_ADMIN_SMS,
      userId: ANA.toString(),
      projectId: PROJECT.toString(),
      isVerified: false,
      isAddedByAdmin: true,
    });
    methodRows["whatsapp"] = [
      {
        _id: ANA_ADMIN_WHATSAPP,
        userId: ANA.toString(),
        projectId: PROJECT.toString(),
        isVerified: false,
        isAddedByAdmin: true,
      },
    ];
  });

  test("with the server's policy on, an admin puts it on the member's ladder, and it is saved", async () => {
    policySpy.mockResolvedValue(true as never);

    await adminSaves(EMAIL_THEN_ADMIN_CALL);

    expect(ladderAfterSave()).toBe(`${ANA_EMAIL}@0,${ANA_ADMIN_CALL}@5`);
    expect(
      createdRules().some((created: UserNotificationRule): boolean => {
        return readPagingId(created.userCallId) === ANA_ADMIN_CALL;
      }),
    ).toBe(true);
  });

  test("an SMS step on such a number is saved the same way", async () => {
    policySpy.mockResolvedValue(true as never);

    await adminSaves([
      {
        methodColumn: "userSmsId",
        methodId: ANA_ADMIN_SMS,
        notifyAfterMinutes: 0,
      },
    ]);

    expect(ladderAfterSave()).toBe(`${ANA_ADMIN_SMS}@0`);
  });

  test("the member may put it on their own ladder too: it is paged whoever saved the step", async () => {
    policySpy.mockResolvedValue(true as never);

    await save({ steps: EMAIL_THEN_ADMIN_CALL });

    expect(ladderAfterSave()).toBe(`${ANA_EMAIL}@0,${ANA_ADMIN_CALL}@5`);
  });

  test("with the policy off - always, on OneUptime Cloud - it is refused, and nothing is written", async () => {
    await expect(adminSaves(EMAIL_THEN_ADMIN_CALL)).rejects.toThrow(
      new BadDataException(PAGING_LADDER_METHOD_NOT_USABLE_MESSAGE),
    );

    expect(createSpy).not.toHaveBeenCalled();
    expect(updateSpy).not.toHaveBeenCalled();
    expect(deleteSpy).not.toHaveBeenCalled();
  });

  test("a number its owner added and never verified is refused even with the policy on: no page calls it", async () => {
    policySpy.mockResolvedValue(true as never);

    await expect(
      adminSaves([
        {
          methodColumn: "userSmsId",
          methodId: ANA_UNVERIFIED_SMS,
          notifyAfterMinutes: 0,
        },
      ]),
    ).rejects.toThrow(PAGING_LADDER_METHOD_NOT_USABLE_MESSAGE);

    expect(createSpy).not.toHaveBeenCalled();
  });

  test("the policy is for SMS and calls: a WhatsApp number an admin added still waits for its owner to verify it", async () => {
    policySpy.mockResolvedValue(true as never);

    await expect(
      adminSaves([
        {
          methodColumn: "userWhatsAppId",
          methodId: ANA_ADMIN_WHATSAPP,
          notifyAfterMinutes: 0,
        },
      ]),
    ).rejects.toThrow(PAGING_LADDER_METHOD_NOT_USABLE_MESSAGE);

    expect(createSpy).not.toHaveBeenCalled();
  });

  test("a policy that cannot be read is a no: the step is refused, not saved", async () => {
    policySpy.mockRejectedValue(new Error("database is away"));

    await expect(adminSaves(EMAIL_THEN_ADMIN_CALL)).rejects.toThrow(
      PAGING_LADDER_METHOD_NOT_USABLE_MESSAGE,
    );

    expect(createSpy).not.toHaveBeenCalled();
  });

  test("the policy is read once for a save, whatever the number of steps", async () => {
    policySpy.mockResolvedValue(true as never);

    await adminSaves([
      ...EMAIL_THEN_ADMIN_CALL,
      {
        methodColumn: "userSmsId",
        methodId: ANA_ADMIN_SMS,
        notifyAfterMinutes: 10,
      },
    ]);

    expect(policySpy).toHaveBeenCalledTimes(1);
  });

  /*
   * What Ask AI's set_how_to_reach_me maps a ladder to: the number is
   * marked not verified yet, so the model is told so and never says every
   * step goes to a verified number. A verified one is not marked.
   */
  test("the methods a ladder may name mark such a number as not verified yet, and only it", async () => {
    policySpy.mockResolvedValue(true as never);

    const methods: Array<PagingLadderMethodReference> =
      await PagingLadderService.getUsableMethods({
        projectId: PROJECT,
        userId: ANA,
      });

    const marked: Array<string> = methods
      .filter((method: PagingLadderMethodReference): boolean => {
        return method.isUsableUnverified === true;
      })
      .map((method: PagingLadderMethodReference): string => {
        return `${method.methodColumn}:${method.methodId}`;
      })
      .sort();

    expect(marked).toEqual(
      [`userCallId:${ANA_ADMIN_CALL}`, `userSmsId:${ANA_ADMIN_SMS}`].sort(),
    );
    // Its owner's verified numbers are named, unmarked.
    expect(methods).toEqual(
      expect.arrayContaining([
        { methodColumn: "userSmsId", methodId: ANA_SMS },
        { methodColumn: "userCallId", methodId: ANA_CALL },
      ]),
    );

    // With the policy off - always, on OneUptime Cloud - it is not named at all.
    policySpy.mockResolvedValue(false as never);

    expect(
      (
        await PagingLadderService.getUsableMethods({
          projectId: PROJECT,
          userId: ANA,
        })
      ).some((method: PagingLadderMethodReference): boolean => {
        return (
          method.isUsableUnverified === true ||
          method.methodId === ANA_ADMIN_CALL ||
          method.methodId === ANA_ADMIN_SMS
        );
      }),
    ).toBe(false);
  });

  test("once its owner verifies it, nothing needs redoing: the same ladder is already saved", async () => {
    // The ladder the admin saved while the number was not verified yet.
    rules = [];

    for (const cell of cells()) {
      if (cell.isArchived) {
        continue;
      }

      rules.push(
        rule({ cell: cell, column: "userEmailId", methodId: ANA_EMAIL }),
        rule({
          cell: cell,
          column: "userCallId",
          methodId: ANA_ADMIN_CALL,
          wait: 5,
        }),
      );
    }

    // Verified now - and with the policy off, it is the verification that counts.
    methodRows["call"]!.find((row: MethodRow): boolean => {
      return row._id === ANA_ADMIN_CALL;
    })!.isVerified = true;

    const result: PagingLadderSaveResult = await save({
      steps: EMAIL_THEN_ADMIN_CALL,
    });

    expect(result.createdCount).toBe(0);
    expect(result.updatedCount).toBe(0);
    expect(result.deletedCount).toBe(0);
    expect(result.unchangedCount).toBe(rules.length);
  });
});

describe("who may change whose ladder", () => {
  test("a member may not change another member's ladder", async () => {
    await expect(
      save({ steps: PUSH_SMS_CALL, target: ANA, props: bobProps([]) }),
    ).rejects.toThrow(
      new NotAuthorizedException(PAGING_LADDER_NOT_ALLOWED_MESSAGE),
    );

    expect(createSpy).not.toHaveBeenCalled();
  });

  test("a member holding only Read may not either", async () => {
    await expect(
      save({
        steps: PUSH_SMS_CALL,
        target: ANA,
        props: bobProps([Permission.ReadProjectUserNotificationRule]),
      }),
    ).rejects.toThrow(PAGING_LADDER_NOT_ALLOWED_MESSAGE);
  });

  test.each([
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.EditProjectUserNotificationRule,
  ])(
    "someone holding %s may, for a member of the project",
    async (permission: Permission) => {
      await save({
        steps: PUSH_SMS_CALL,
        target: ANA,
        props: bobProps([permission]),
      });

      expect(memberSpy).toHaveBeenCalledTimes(1);
      expect(
        (
          memberSpy.mock.calls[0]![0] as { targetUserId: ObjectID }
        ).targetUserId.toString(),
      ).toBe(ANA.toString());
      expect(createSpy).toHaveBeenCalled();
    },
  );

  test("not for somebody who is not a member of the project (R1)", async () => {
    memberSpy.mockRejectedValue(new BadDataException("not a member"));

    await expect(
      save({
        steps: PUSH_SMS_CALL,
        target: ANA,
        props: bobProps([Permission.ProjectAdmin]),
      }),
    ).rejects.toThrow("not a member");

    expect(createSpy).not.toHaveBeenCalled();
  });

  test("the methods checked are the member's, never the admin's", async () => {
    await expect(
      save({
        steps: [
          {
            methodColumn: "userSmsId",
            methodId: BOB_SMS,
            notifyAfterMinutes: 0,
          },
        ],
        target: ANA,
        props: bobProps([Permission.ProjectAdmin]),
      }),
    ).rejects.toThrow(PAGING_LADDER_METHOD_NOT_USABLE_MESSAGE);
  });

  test("the admin's change is audited per row, and Ana is told once", async () => {
    await save({
      steps: PUSH_SMS_CALL,
      target: ANA,
      props: bobProps([Permission.ProjectAdmin]),
    });

    // Six created, six changed, six deleted.
    expect(auditSpy).toHaveBeenCalledTimes(18);

    const calls: Array<{
      action: AuditLogAction;
      actorUserId: ObjectID;
      ownerUserId: ObjectID;
      notifyOwner: boolean;
    }> = auditSpy.mock.calls.map((call: Array<unknown>) => {
      return call[0] as never;
    });

    expect(
      calls.filter((call: { notifyOwner: boolean }): boolean => {
        return call.notifyOwner;
      }),
    ).toHaveLength(1);

    for (const call of calls) {
      expect(call.actorUserId.toString()).toBe(BOB.toString());
      expect(call.ownerUserId.toString()).toBe(ANA.toString());
    }

    expect(
      calls.map((call: { action: AuditLogAction }): AuditLogAction => {
        return call.action;
      }),
    ).toEqual([
      ...Array(6).fill(AuditLogAction.Create),
      ...Array(6).fill(AuditLogAction.Update),
      ...Array(6).fill(AuditLogAction.Delete),
    ]);
  });

  /*
   * Each rule is written on its own, and the ones written stay when a write
   * after them fails: they are in the audit log, which used to be written
   * only once every row was, and Ana is told (#9616).
   */
  test("a write that fails half way leaves the rows written before it audited, each once, and Ana told once", async () => {
    // The third rule to change is refused: six created and two changed stay.
    let updates: number = 0;

    updateSpy.mockImplementation((async () => {
      updates++;

      if (updates === 3) {
        throw new BadDataException("The rule could not be saved.");
      }
    }) as never);

    await expect(
      save({
        steps: PUSH_SMS_CALL,
        target: ANA,
        props: bobProps([Permission.ProjectAdmin]),
      }),
    ).rejects.toThrow("The rule could not be saved.");

    // Nothing is deleted once a write failed.
    expect(deleteSpy).not.toHaveBeenCalled();

    const calls: Array<{
      action: AuditLogAction;
      actorUserId: ObjectID;
      ownerUserId: ObjectID;
      ruleId: ObjectID | undefined;
      notifyOwner: boolean;
    }> = auditSpy.mock.calls.map((call: Array<unknown>) => {
      return call[0] as never;
    });

    expect(
      calls.map((call: { action: AuditLogAction }): AuditLogAction => {
        return call.action;
      }),
    ).toEqual([
      ...Array(6).fill(AuditLogAction.Create),
      ...Array(2).fill(AuditLogAction.Update),
    ]);

    // The rows changed are the two written, never the one refused.
    const changedIds: Array<string> = updateSpy.mock.calls
      .slice(0, 2)
      .map((call: Array<unknown>): string => {
        return readPagingId((call[0] as { id: ObjectID }).id);
      });

    expect(
      calls.slice(6).map((call: { ruleId: ObjectID | undefined }): string => {
        return readPagingId(call.ruleId);
      }),
    ).toEqual(changedIds);

    expect(
      calls.filter((call: { notifyOwner: boolean }): boolean => {
        return call.notifyOwner;
      }),
    ).toHaveLength(1);

    for (const call of calls) {
      expect(call.actorUserId.toString()).toBe(BOB.toString());
      expect(call.ownerUserId.toString()).toBe(ANA.toString());
    }
  });

  test("a first write that fails writes nothing, so audits nothing and tells nobody", async () => {
    createSpy.mockRejectedValue(
      new BadDataException("The rule could not be saved.") as never,
    );

    await expect(
      save({
        steps: PUSH_SMS_CALL,
        target: ANA,
        props: bobProps([Permission.ProjectAdmin]),
      }),
    ).rejects.toThrow("The rule could not be saved.");

    expect(updateSpy).not.toHaveBeenCalled();
    expect(deleteSpy).not.toHaveBeenCalled();
    expect(auditSpy).not.toHaveBeenCalled();
  });

  test("a master admin may", async () => {
    await save({
      steps: PUSH_SMS_CALL,
      target: ANA,
      props: { userId: BOB, tenantId: PROJECT, isMasterAdmin: true },
    });

    expect(createSpy).toHaveBeenCalled();
  });

  test("the permissions match the rule model's own write list", () => {
    const model: UserNotificationRule = new UserNotificationRule();

    for (const list of [
      model.getCreatePermissions(),
      model.getUpdatePermissions(),
      model.getDeletePermissions(),
    ]) {
      expect(
        list.filter((permission: Permission): boolean => {
          return permission !== Permission.CurrentUser;
        }),
      ).toEqual([...PAGING_LADDER_ADMIN_WRITE_PERMISSIONS]);
    }
  });
});

describe("the refusals say what to do next", () => {
  test.each([
    PAGING_LADDER_NOT_ALLOWED_MESSAGE,
    PAGING_LADDER_METHOD_NOT_USABLE_MESSAGE,
    PAGING_LADDER_DEFAULT_NOT_ALLOWED_MESSAGE,
    PAGING_LADDER_NO_DEFAULT_MESSAGE,
    PAGING_LADDER_DEFAULT_FAILED_MESSAGE,
  ])("%s", (message: string) => {
    expect(message).toMatch(/^[A-Z].*\.$/);
  });
});

/*
 * APPLYING THE PROJECT'S DEFAULT LADDER (#7450): "push and SMS at once,
 * then a call after five minutes", by channel, applied by an admin to the
 * members they pick. Ana has every channel; Bob has SMS and email, and
 * pages by email now; Cy has only email.
 */
describe("applying the project's default ladder", () => {
  const CY: ObjectID = new ObjectID("10000000-0000-4000-8000-0000000000c1");
  const BOB_EMAIL: string = "30000000-0000-4000-8000-0000000000b3";
  const CY_EMAIL: string = "30000000-0000-4000-8000-0000000000c2";

  const DEFAULT_LADDER: Array<Record<string, unknown>> = [
    { channel: OnCallPageChannel.Push, notifyAfterMinutes: 0 },
    { channel: OnCallPageChannel.SMS, notifyAfterMinutes: 0 },
    { channel: OnCallPageChannel.Call, notifyAfterMinutes: 5 },
  ];

  let projectSpy: jest.SpyInstance;

  const projectWith: (defaultPagingLadder: unknown) => Project = (
    defaultPagingLadder: unknown,
  ): Project => {
    const project: Project = new Project();
    project.id = PROJECT;
    project.defaultPagingLadder = defaultPagingLadder as never;
    return project;
  };

  const live: () => Array<PagingLadderCell> = (): Array<PagingLadderCell> => {
    return cells().filter((cell: PagingLadderCell): boolean => {
      return !cell.isArchived;
    });
  };

  const applyTo: (
    userIds: Array<ObjectID>,
    props?: DatabaseCommonInteractionProps,
  ) => Promise<Array<PagingLadderDefaultMemberResult>> = (
    userIds: Array<ObjectID>,
    props?: DatabaseCommonInteractionProps,
  ): Promise<Array<PagingLadderDefaultMemberResult>> => {
    return PagingLadderService.applyDefaultLadderToMembers({
      projectId: PROJECT,
      userIds: userIds,
      props: props || bobProps([Permission.ProjectAdmin]),
    });
  };

  // What a member's rules page after the writes, read as How to Reach Me reads them.
  const ladderOf: (userId: ObjectID) => string = (userId: ObjectID): string => {
    const own: Array<PagingLadderRule> = rulesAfterSave().filter(
      (row: PagingLadderRule): boolean => {
        const created: UserNotificationRule | undefined = createdRules().find(
          (candidate: UserNotificationRule): boolean => {
            return (
              candidate.ruleType === row.ruleType &&
              readPagingId(candidate.userEmailId) ===
                readPagingId(row.userEmailId) &&
              readPagingId(candidate.userSmsId) ===
                readPagingId(row.userSmsId) &&
              readPagingId(candidate.userCallId) ===
                readPagingId(row.userCallId) &&
              readPagingId(candidate.userPushId) ===
                readPagingId(row.userPushId)
            );
          },
        );
        const original: UserNotificationRule | undefined = rules.find(
          (candidate: UserNotificationRule): boolean => {
            return readPagingId(candidate.id) === readPagingId(row._id);
          },
        );
        const owner: unknown = original
          ? original.userId
          : created
            ? created.userId
            : undefined;

        return readPagingId(owner) === userId.toString();
      },
    );

    const reading: {
      steps: Array<{ methodId: string }>;
      isOneLadder: boolean;
    } = readPagingLadder({ cells: cells(), rules: own });

    expect(reading.isOneLadder).toBe(true);

    return reading.steps
      .map((step: { methodId: string; notifyAfterMinutes?: number }) => {
        return `${step.methodId}@${step.notifyAfterMinutes}`;
      })
      .join(",");
  };

  beforeEach(() => {
    projectSpy = jest
      .spyOn(ProjectService, "findOneById")
      .mockResolvedValue(projectWith(DEFAULT_LADDER) as never);

    methodRows["email"]!.push(
      {
        _id: BOB_EMAIL,
        userId: BOB.toString(),
        projectId: PROJECT.toString(),
        isVerified: true,
      },
      {
        _id: CY_EMAIL,
        userId: CY.toString(),
        projectId: PROJECT.toString(),
        isVerified: true,
      },
    );

    // Bob and Cy page by email at once, in every live card.
    for (const cell of live()) {
      rules.push(
        rule({
          cell: cell,
          userId: BOB,
          column: "userEmailId",
          methodId: BOB_EMAIL,
        }),
        rule({
          cell: cell,
          userId: CY,
          column: "userEmailId",
          methodId: CY_EMAIL,
        }),
      );
    }
  });

  test("somebody with every channel gets exactly the default", async () => {
    const [result] = await applyTo([ANA]);

    expect(result!.outcome).toBe(PagingLadderDefaultOutcome.Applied);
    expect(result!.leftOutChannels).toEqual([]);
    expect(result!.keptChannels).toEqual([]);
    expect(result!.changedRuleCount).toBeGreaterThan(0);
    expect(ladderOf(ANA)).toBe(`${ANA_PUSH}@0,${ANA_SMS}@0,${ANA_CALL}@5`);
  });

  test("somebody with no verified push or call keeps their own email in their place", async () => {
    const [result] = await applyTo([BOB]);

    expect(result!.outcome).toBe(PagingLadderDefaultOutcome.Applied);
    expect(result!.leftOutChannels).toEqual([
      OnCallPageChannel.Push,
      OnCallPageChannel.Call,
    ]);
    expect(result!.keptChannels).toEqual([OnCallPageChannel.Email]);
    expect(
      result!.appliedSteps.map((step: PagingLadderDefaultStep) => {
        return step.channel;
      }),
    ).toEqual([OnCallPageChannel.SMS]);
    expect(result!.message).toBe(
      "Applied the default ladder to their rules for every severity. Left out push notification and phone call: they have not verified them yet. Kept their own email steps meanwhile.",
    );
    expect(ladderOf(BOB)).toBe(`${BOB_EMAIL}@0,${BOB_SMS}@0`);
  });

  describe("a number an administrator added for them, not verified yet (#12627)", () => {
    const BOB_ADMIN_CALL: string = "30000000-0000-4000-8000-0000000000b4";

    beforeEach(() => {
      methodRows["call"]!.push({
        _id: BOB_ADMIN_CALL,
        userId: BOB.toString(),
        projectId: PROJECT.toString(),
        isVerified: false,
        isAddedByAdmin: true,
      });
    });

    test("with the server's policy on, the default's call step pages it", async () => {
      policySpy.mockResolvedValue(true as never);

      const [result] = await applyTo([BOB]);

      expect(result!.outcome).toBe(PagingLadderDefaultOutcome.Applied);
      expect(result!.leftOutChannels).toEqual([OnCallPageChannel.Push]);
      expect(ladderOf(BOB)).toBe(
        `${BOB_EMAIL}@0,${BOB_SMS}@0,${BOB_ADMIN_CALL}@5`,
      );
    });

    test("with the policy off it is left out, as a page would never call it", async () => {
      const [result] = await applyTo([BOB]);

      expect(result!.leftOutChannels).toEqual([
        OnCallPageChannel.Push,
        OnCallPageChannel.Call,
      ]);
      expect(ladderOf(BOB)).toBe(`${BOB_EMAIL}@0,${BOB_SMS}@0`);
    });
  });

  test("somebody with none of the default's channels is skipped: nothing written, nobody mailed", async () => {
    const [result] = await applyTo([CY]);

    expect(result!.outcome).toBe(PagingLadderDefaultOutcome.Skipped);
    expect(result!.message).toBe(PAGING_LADDER_DEFAULT_SKIPPED_MESSAGE);
    expect(result!.leftOutChannels).toEqual([
      OnCallPageChannel.Push,
      OnCallPageChannel.SMS,
      OnCallPageChannel.Call,
    ]);
    expect(createSpy).not.toHaveBeenCalled();
    expect(updateSpy).not.toHaveBeenCalled();
    expect(deleteSpy).not.toHaveBeenCalled();
    expect(auditSpy).not.toHaveBeenCalled();
  });

  test("each member is audited per row and told once; a skipped one is neither", async () => {
    const admin: ObjectID = new ObjectID(
      "10000000-0000-4000-8000-0000000000d1",
    );

    await applyTo([ANA, BOB, CY], {
      ...bobProps([Permission.ProjectAdmin]),
      userId: admin,
    });

    const calls: Array<{
      ownerUserId: ObjectID;
      actorUserId: ObjectID;
      notifyOwner: boolean;
    }> = auditSpy.mock.calls.map((call: Array<unknown>) => {
      return call[0] as never;
    });

    const writes: number =
      createSpy.mock.calls.length +
      updateSpy.mock.calls.length +
      deleteSpy.mock.calls.length;

    // One audit entry per row written, every one of them the admin's doing.
    expect(writes).toBeGreaterThan(0);
    expect(calls).toHaveLength(writes);

    for (const call of calls) {
      expect(call.actorUserId.toString()).toBe(admin.toString());
      expect(call.ownerUserId.toString()).not.toBe(CY.toString());
    }

    // One email each to Ana and Bob, however many cards changed; none to Cy.
    const mailed: Array<string> = calls
      .filter((call: { notifyOwner: boolean }): boolean => {
        return call.notifyOwner;
      })
      .map((call: { ownerUserId: ObjectID }): string => {
        return call.ownerUserId.toString();
      });

    expect(mailed).toEqual([ANA.toString(), BOB.toString()]);
  });

  test("an admin's own rules, applied by themselves, are not an admin's change: no audit, no email", async () => {
    const [result] = await applyTo([BOB], bobProps([Permission.ProjectAdmin]));

    expect(result!.outcome).toBe(PagingLadderDefaultOutcome.Applied);
    expect(createSpy).toHaveBeenCalled();
    expect(auditSpy).not.toHaveBeenCalled();
  });

  test("a member already on the default is left as they are: no write, no email", async () => {
    await applyTo([ANA]);

    // Ana's rows as the first application left them.
    rules = [
      ...rules.filter((row: UserNotificationRule): boolean => {
        return readPagingId(row.userId) !== ANA.toString();
      }),
    ];

    for (const cell of live()) {
      rules.push(
        rule({ cell: cell, column: "userPushId", methodId: ANA_PUSH }),
        rule({ cell: cell, column: "userSmsId", methodId: ANA_SMS }),
        rule({
          cell: cell,
          column: "userCallId",
          methodId: ANA_CALL,
          wait: 5,
        }),
      );
    }

    createSpy.mockClear();
    updateSpy.mockClear();
    deleteSpy.mockClear();
    auditSpy.mockClear();

    const [result] = await applyTo([ANA]);

    expect(result!.outcome).toBe(PagingLadderDefaultOutcome.Applied);
    expect(result!.changedRuleCount).toBe(0);
    expect(createSpy).not.toHaveBeenCalled();
    expect(updateSpy).not.toHaveBeenCalled();
    expect(deleteSpy).not.toHaveBeenCalled();
    expect(auditSpy).not.toHaveBeenCalled();
  });

  test("never for somebody who is not a member; the others still get it (partial results)", async () => {
    memberSpy.mockImplementation((async (data: { targetUserId: ObjectID }) => {
      if (data.targetUserId.toString() === BOB.toString()) {
        throw new BadDataException(
          "Cannot create a notification rule for this user because they are not a member of this project.",
        );
      }
    }) as never);

    const results: Array<PagingLadderDefaultMemberResult> = await applyTo([
      ANA,
      BOB,
      CY,
    ]);

    expect(
      results.map((result: PagingLadderDefaultMemberResult) => {
        return [result.userId, result.outcome];
      }),
    ).toEqual([
      [ANA.toString(), PagingLadderDefaultOutcome.Applied],
      [BOB.toString(), PagingLadderDefaultOutcome.Failed],
      [CY.toString(), PagingLadderDefaultOutcome.Skipped],
    ]);
    expect(results[1]!.message).toMatch(/not a member of this project/);

    // Nothing of Bob's was written.
    for (const created of createdRules()) {
      expect(readPagingId(created.userId)).not.toBe(BOB.toString());
    }
  });

  test("a failure nobody explained says what to do, and the rest go on", async () => {
    let calls: number = 0;

    createSpy.mockImplementation((async (
      createBy: CreateBy<UserNotificationRule>,
    ) => {
      calls++;

      if (readPagingId(createBy.data.userId) === ANA.toString()) {
        throw new Error("connection reset");
      }

      createBy.data.id = new ObjectID(
        `60000000-0000-4000-8000-${String(calls).padStart(12, "0")}`,
      );
      return createBy.data;
    }) as never);

    const results: Array<PagingLadderDefaultMemberResult> = await applyTo([
      ANA,
      BOB,
    ]);

    expect(results[0]!.outcome).toBe(PagingLadderDefaultOutcome.Failed);
    expect(results[0]!.message).toBe(PAGING_LADDER_DEFAULT_FAILED_MESSAGE);
    expect(results[1]!.outcome).toBe(PagingLadderDefaultOutcome.Applied);
  });

  test("the methods are always the member's own verified ones, never the admin's", async () => {
    await applyTo([BOB], {
      ...bobProps([Permission.ProjectAdmin]),
      userId: ANA,
    });

    for (const created of createdRules()) {
      expect(readPagingId(created.userId)).toBe(BOB.toString());
      expect(readPagingId(created.userSmsId)).toBe(BOB_SMS);
    }
  });

  test("a project with no default refuses before anything is read or written", async () => {
    projectSpy.mockResolvedValue(projectWith(null) as never);

    await expect(applyTo([ANA])).rejects.toThrow(
      new BadDataException(PAGING_LADDER_NO_DEFAULT_MESSAGE),
    );
    expect(memberSpy).not.toHaveBeenCalled();
    expect(createSpy).not.toHaveBeenCalled();
  });

  describe("who may apply it", () => {
    test.each([
      ["a member", []],
      [
        "a member holding only Read",
        [Permission.ReadProjectUserNotificationRule],
      ],
      [
        "a member of the on-call team",
        [Permission.EditProjectOnCallDutyPolicy],
      ],
    ])(
      "%s may not - not even to themselves",
      async (_name: string, permissions: Array<Permission>) => {
        for (const target of [ANA, BOB]) {
          await expect(
            applyTo([target], bobProps(permissions)),
          ).rejects.toThrow(
            new NotAuthorizedException(
              PAGING_LADDER_DEFAULT_NOT_ALLOWED_MESSAGE,
            ),
          );
        }

        expect(projectSpy).not.toHaveBeenCalled();
        expect(createSpy).not.toHaveBeenCalled();
      },
    );

    test.each([
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProjectUserNotificationRule,
    ])("someone holding %s may", async (permission: Permission) => {
      const [result] = await applyTo([ANA], bobProps([permission]));

      expect(result!.outcome).toBe(PagingLadderDefaultOutcome.Applied);
      expect(createSpy).toHaveBeenCalled();
    });

    test("a master admin may", async () => {
      const [result] = await applyTo([ANA], {
        userId: BOB,
        tenantId: PROJECT,
        isMasterAdmin: true,
      });

      expect(result!.outcome).toBe(PagingLadderDefaultOutcome.Applied);
    });

    test("one member at a time is refused the same way", async () => {
      await expect(
        PagingLadderService.applyDefaultLadder({
          projectId: PROJECT,
          targetUserId: ANA,
          props: bobProps([]),
        }),
      ).rejects.toThrow(PAGING_LADDER_DEFAULT_NOT_ALLOWED_MESSAGE);
    });
  });
});
