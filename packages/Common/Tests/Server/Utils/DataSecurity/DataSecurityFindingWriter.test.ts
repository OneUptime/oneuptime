import DataSecurityFindingWriter, {
  CustomDataTypeSummary,
  DataSecurityScanKind,
  DataSecurityScanStatus,
  FINDING_FRESHNESS_IN_DAYS,
  FINDING_RETENTION_IN_DAYS,
  getFindingKey,
  MAX_FINDINGS_PER_STORE,
  RecordContentScanInput,
  RecordContentScanOutput,
} from "../../../../Server/Utils/DataSecurity/DataSecurityFindingWriter";
import {
  ContentScanResult,
  DataStoreLocationKind,
  emptyContentScanResult,
  LocationFindings,
  MAX_READ_LOG_ENTRIES,
} from "../../../../Server/Utils/DataSecurity/DataSecurityScanTypes";
import {
  DATA_SECURITY_EVALUATE_PROJECT_JOB,
  DATA_SECURITY_JUDGE_FINDINGS_JOB,
  DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB,
  JUDGE_FINDINGS_DELAY_IN_MS,
} from "../../../../Server/Utils/DataSecurity/DataSecurityJobs";
import AIService from "../../../../Server/Services/AIService";
import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import DataSecurityScanService from "../../../../Server/Services/DataSecurityScanService";
import DataStoreFindingService from "../../../../Server/Services/DataStoreFindingService";
import DataStoreService from "../../../../Server/Services/DataStoreService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import logger from "../../../../Server/Utils/Logger";
import DataSecurityScan from "../../../../Models/DatabaseModels/DataSecurityScan";
import DataStore from "../../../../Models/DatabaseModels/DataStore";
import DataStoreFinding from "../../../../Models/DatabaseModels/DataStoreFinding";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { getTableColumns } from "../../../../Types/Database/TableColumn";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import DataCategory from "../../../../Types/DataSecurity/DataCategory";
import DataConfidence from "../../../../Types/DataSecurity/DataConfidence";
import DataSensitivity from "../../../../Types/DataSecurity/DataSensitivity";
import {
  DataStorePostureFacts,
  DataStorePostureReadFrom,
} from "../../../../Types/DataSecurity/DataStorePosture";
import {
  FindingSampleRecord,
  MAX_FINDING_SAMPLE_RECORDS,
} from "../../../../Types/DataSecurity/FindingSampleRecord";
import {
  classifyField,
  FieldClassification,
} from "../../../../Utils/DataSecurity/FieldClassifier";
import { UnplacedField } from "../../../../Utils/DataSecurity/UnplacedFields";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * A scan's result written down (DataSecurityFindingWriter): one finding per
 * data type and location - created once, updated after - with masked
 * samples only when the project keeps them, one scan row saying what was
 * read, the store's own summary, old findings pruned, and the project's
 * evaluation queued. Postgres is an in-memory table of findings here, and
 * the scan and store writes are recorded.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const STORE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const PROBE_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const NOW: Date = new Date("2026-10-27T12:00:00.000Z");
const STARTED_AT: Date = new Date(NOW.getTime() - 90 * 1000);
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

interface FindByArgument {
  query: JSONObject;
  select?: JSONObject | undefined;
  skip?: number | undefined;
  limit?: number | undefined;
}

let table: Array<DataStoreFinding>;
let clock: Date;
let store: DataStore | null;
let findSpy: jest.SpyInstance;
let createSpy: jest.SpyInstance;
let updateSpy: jest.SpyInstance;
let deleteSpy: jest.SpyInstance;
let scanSpy: jest.SpyInstance;
let storeUpdateSpy: jest.SpyInstance;
let queueSpy: jest.SpyInstance;
let errorSpy: jest.SpyInstance;

beforeEach(() => {
  table = [];
  clock = NOW;
  store = new DataStore(STORE_ID);
  store.fingerprints = {};

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(clock.getTime());
  });

  findSpy = jest
    .spyOn(DataStoreFindingService, "findBy")
    .mockImplementation((async (findBy: FindByArgument) => {
      const keys: Includes | undefined = findBy.query["findingKey"] as
        | Includes
        | undefined;

      return table
        .filter((row: DataStoreFinding) => {
          return (
            row.dataStoreId?.toString() ===
              (findBy.query["dataStoreId"] as ObjectID).toString() &&
            (!keys ||
              (keys.values as Array<string>).includes(row.findingKey || ""))
          );
        })
        .slice(0, Number(findBy.limit));
    }) as never);
  createSpy = jest
    .spyOn(DataStoreFindingService, "create")
    .mockImplementation((async (
      createBy: CreateBy<DataStoreFinding>,
    ): Promise<DataStoreFinding> => {
      createBy.data.id = ObjectID.generate();
      table.push(createBy.data);
      return createBy.data;
    }) as never);
  updateSpy = jest
    .spyOn(DataStoreFindingService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (data: { id: ObjectID; data: JSONObject }) => {
      const row: DataStoreFinding | undefined = table.find(
        (finding: DataStoreFinding) => {
          return finding.id?.toString() === data.id.toString();
        },
      );

      for (const [column, value] of Object.entries(data.data)) {
        row!.setColumnValue(column, value);
      }
    }) as never);
  deleteSpy = jest
    .spyOn(DataStoreFindingService, "deleteOneById")
    .mockImplementation((async (data: { id: ObjectID }) => {
      table = table.filter((finding: DataStoreFinding) => {
        return finding.id?.toString() !== data.id.toString();
      });
    }) as never);
  scanSpy = jest
    .spyOn(DataSecurityScanService, "create")
    .mockImplementation((async (
      createBy: CreateBy<DataSecurityScan>,
    ): Promise<DataSecurityScan> => {
      createBy.data.id = ObjectID.generate();
      return createBy.data;
    }) as never);
  jest.spyOn(DataStoreService, "findOneById").mockImplementation((async () => {
    return store;
  }) as never);
  storeUpdateSpy = jest
    .spyOn(DataStoreService, "updateColumnsByIdWithoutHooks")
    .mockResolvedValue(undefined as never);
  queueSpy = jest.spyOn(Queue, "addJob").mockResolvedValue(undefined as never);
  errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

function classification(
  dataTypeId: string,
  overrides: Partial<FieldClassification> = {},
): FieldClassification {
  return {
    dataTypeId,
    matchCount: 8,
    testValueCount: 1,
    confidence: DataConfidence.High,
    maskedSamples: ["p***@a***.io"],
    distinctValues: 7,
    distinctValuesCapped: false,
    matchRatio: 0.666,
    valueCount: 12,
    valuesWithMatch: 8,
    isFreeText: false,
    nameHinted: true,
    foundByName: false,
    ...overrides,
  };
}

function location(
  where: string,
  classifications: Array<FieldClassification>,
  locationKind: DataStoreLocationKind = DataStoreLocationKind.Column,
): LocationFindings {
  return { location: where, locationKind, classifications };
}

function resultOf(
  overrides: Partial<ContentScanResult> = {},
): ContentScanResult {
  return { ...emptyContentScanResult(), ...overrides };
}

function scanInput(
  overrides: Partial<RecordContentScanInput> = {},
): RecordContentScanInput {
  return {
    projectId: PROJECT_ID,
    dataStoreId: STORE_ID,
    kind: DataSecurityScanKind.Content,
    result: resultOf(),
    startedAt: STARTED_AT,
    keepMaskedSamples: true,
    contentScanIntervalInHours: 24,
    ...overrides,
  };
}

function record(
  overrides: Partial<RecordContentScanInput> = {},
): Promise<RecordContentScanOutput> {
  return DataSecurityFindingWriter.recordContentScan(scanInput(overrides));
}

function findingAt(dataTypeId: string, where: string): DataStoreFinding {
  const found: DataStoreFinding | undefined = table.find(
    (finding: DataStoreFinding) => {
      return finding.findingKey === getFindingKey(dataTypeId, where);
    },
  );

  if (!found) {
    throw new Error(`No finding of ${dataTypeId} at ${where}.`);
  }

  return found;
}

function writtenScan(): DataSecurityScan {
  expect(scanSpy).toHaveBeenCalledTimes(1);
  return (scanSpy.mock.calls[0]![0] as CreateBy<DataSecurityScan>).data;
}

function storeWrite(): JSONObject {
  expect(storeUpdateSpy).toHaveBeenCalledTimes(1);
  return (storeUpdateSpy.mock.calls[0]![0] as { data: JSONObject }).data;
}

function keyLookups(): Array<Array<string>> {
  return findSpy.mock.calls
    .map((call: Array<unknown>): FindByArgument => {
      return call[0] as FindByArgument;
    })
    .filter((findBy: FindByArgument) => {
      return Boolean(findBy.query["findingKey"]);
    })
    .map((findBy: FindByArgument): Array<string> => {
      return (findBy.query["findingKey"] as Includes).values as Array<string>;
    });
}

// A card number of the issuer prefix 4539 that passes the Luhn check, built here.
function cardNumber(random: SeededRandom): string {
  let digits: string = "4539";

  while (digits.length < 15) {
    digits += String(random(10));
  }

  let sum: number = 0;

  for (let index: number = 0; index < 15; index++) {
    let digit: number = Number(digits[14 - index]);

    if (index % 2 === 0) {
      digit *= 2;

      if (digit > 9) {
        digit -= 9;
      }
    }

    sum += digit;
  }

  return digits + String((10 - (sum % 10)) % 10);
}

describe("the writer's constants", () => {
  test("findings count for 30 days, are kept for 90, and a store keeps at most 2000", () => {
    expect(FINDING_FRESHNESS_IN_DAYS).toBe(30);
    expect(FINDING_RETENTION_IN_DAYS).toBe(90);
    expect(MAX_FINDINGS_PER_STORE).toBe(2000);
  });

  test("a finding is keyed by its data type and location, at most 500 characters", () => {
    expect(getFindingKey("email-address", "public.users.email")).toBe(
      "email-address|public.users.email",
    );
    expect(getFindingKey("email-address", "x".repeat(600))).toHaveLength(500);
    expect(getFindingKey("email-address", "x".repeat(600))).toBe(
      `email-address|${"x".repeat(486)}`,
    );
  });
});

describe("recordContentScan: findings", () => {
  test("one finding per data type and location, keyed by both", async () => {
    const output: RecordContentScanOutput = await record({
      result: resultOf({
        locations: [
          location("public.users.email", [classification("email-address")]),
          location(
            "exports/*/users-*.csv",
            [
              classification("email-address"),
              classification("credit-card-number", {
                maskedSamples: ["**** **** **** 6467"],
              }),
            ],
            DataStoreLocationKind.Object,
          ),
        ],
      }),
    });

    expect(output.findingsWritten).toBe(3);
    expect(
      table
        .map((finding: DataStoreFinding): string => {
          return finding.findingKey || "";
        })
        .sort(),
    ).toEqual([
      "credit-card-number|exports/*/users-*.csv",
      "email-address|exports/*/users-*.csv",
      "email-address|public.users.email",
    ]);

    const finding: DataStoreFinding = findingAt(
      "credit-card-number",
      "exports/*/users-*.csv",
    );

    expect(finding.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(finding.dataStoreId?.toString()).toBe(STORE_ID.toString());
    expect(finding.dataTypeId).toBe("credit-card-number");
    expect(finding.location).toBe("exports/*/users-*.csv");
    expect(finding.locationKind).toBe(DataStoreLocationKind.Object);
    expect(finding.dataTypeName).toBe("Card number");
    expect(finding.dataCategory).toBe(DataCategory.Financial);
    expect(finding.sensitivity).toBe(DataSensitivity.Restricted);
    expect(finding.confidence).toBe(DataConfidence.High);
    expect(finding.matchCount).toBe(8);
    expect(finding.valueCount).toBe(12);
    expect(finding.matchPercent).toBe(67);
    expect(finding.distinctValues).toBe(7);
    expect(finding.testValueCount).toBe(1);
    expect(finding.maskedSamples).toEqual(["**** **** **** 6467"]);
    expect(finding.isFreeText).toBe(false);
    expect(finding.isNameHinted).toBe(true);
    expect(finding.isFoundByName).toBe(false);
    expect(finding.firstSeenAt).toEqual(NOW);
    expect(finding.lastSeenAt).toEqual(NOW);
    expect(
      (createSpy.mock.calls[0]![0] as CreateBy<DataStoreFinding>).props,
    ).toEqual({ isRoot: true });
    // Patterns found every one of them, not the names-and-addresses model.
    expect(finding.isFoundByModel).toBe(false);
  });

  // The scanner's names-and-addresses model, run on free text (#10373).
  test("a finding the names-and-addresses model made says so", async () => {
    await record({
      result: resultOf({
        locations: [
          location("public.tickets.body", [
            classification("person-name", {
              isFreeText: true,
              nameHinted: false,
              foundByModel: true,
            }),
          ]),
        ],
      }),
    });

    const finding: DataStoreFinding = findingAt(
      "person-name",
      "public.tickets.body",
    );

    expect(finding.isFoundByModel).toBe(true);
    expect(finding.isFreeText).toBe(true);
  });

  test("a custom data type is named and graded as its project defined it; an unknown one by its id", async () => {
    const customTypes: Map<string, CustomDataTypeSummary> = new Map([
      [
        "custom:loyalty",
        {
          name: "Loyalty card number",
          category: DataCategory.Financial,
          sensitivity: DataSensitivity.Confidential,
        },
      ],
    ]);

    await record({
      customDataTypes: customTypes,
      result: resultOf({
        locations: [
          location("members.card", [
            classification("custom:loyalty"),
            classification("custom:gone"),
          ]),
        ],
      }),
    });

    expect(findingAt("custom:loyalty", "members.card")).toMatchObject({
      dataTypeName: "Loyalty card number",
      dataCategory: DataCategory.Financial,
      sensitivity: DataSensitivity.Confidential,
    });

    const unknown: DataStoreFinding = findingAt("custom:gone", "members.card");

    expect(unknown.dataTypeName).toBe("custom:gone");
    expect(unknown.dataCategory).toBeUndefined();
    expect(unknown.sensitivity).toBeUndefined();
  });

  test("a finding seen before is brought up to date, not made again, and keeps its first sighting", async () => {
    await record({
      result: resultOf({
        locations: [
          location("public.users.email", [classification("email-address")]),
        ],
      }),
    });

    const first: DataStoreFinding = findingAt(
      "email-address",
      "public.users.email",
    );
    const firstId: string = first.id!.toString();

    clock = new Date(NOW.getTime() + DAY_IN_MS);
    createSpy.mockClear();

    const output: RecordContentScanOutput = await record({
      result: resultOf({
        locations: [
          location("public.users.email", [
            classification("email-address", {
              matchCount: 40,
              confidence: DataConfidence.Medium,
              maskedSamples: ["q***@b***.io"],
            }),
          ]),
        ],
      }),
    });

    expect(output.findingsWritten).toBe(1);
    expect(createSpy).not.toHaveBeenCalled();
    expect(table).toHaveLength(1);
    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(
      (updateSpy.mock.calls[0]![0] as { id: ObjectID }).id.toString(),
    ).toBe(firstId);

    const update: JSONObject = (
      updateSpy.mock.calls[0]![0] as { data: JSONObject }
    ).data;

    expect(update).toEqual({
      dataTypeName: "Email address",
      dataCategory: DataCategory.ContactAndIdentity,
      sensitivity: DataSensitivity.Confidential,
      confidence: DataConfidence.Medium,
      matchCount: 40,
      valueCount: 12,
      matchPercent: 67,
      distinctValues: 7,
      testValueCount: 1,
      maskedSamples: ["q***@b***.io"],
      isFreeText: false,
      isNameHinted: true,
      isFoundByName: false,
      // A pattern found it, not the names-and-addresses model (#10373).
      isFoundByModel: false,
      // By its shape alone, in this scan and the one before (#11502).
      isFoundByContext: false,
      locationKind: DataStoreLocationKind.Column,
      lastSeenAt: clock,
      // A detector found it: it is not, or no longer, OneUptime AI's suggestion.
      isAiSuggested: false,
      aiReason: null,
    });

    const after: DataStoreFinding = findingAt(
      "email-address",
      "public.users.email",
    );

    expect(after.firstSeenAt).toEqual(NOW);
    expect(after.lastSeenAt).toEqual(clock);
    expect(after.matchCount).toBe(40);
  });

  test("a finding the names-and-addresses model made says so, until a scan finds it by a pattern", async () => {
    await record({
      result: resultOf({
        locations: [
          location("public.orders.notes", [
            classification("person-name", {
              isFreeText: true,
              nameHinted: false,
              foundByModel: true,
            }),
          ]),
        ],
      }),
    });

    expect(findingAt("person-name", "public.orders.notes").isFoundByModel).toBe(
      true,
    );

    await record({
      result: resultOf({
        locations: [
          location("public.orders.notes", [
            classification("person-name", {
              isFreeText: true,
              nameHinted: false,
            }),
          ]),
        ],
      }),
    });

    expect(findingAt("person-name", "public.orders.notes").isFoundByModel).toBe(
      false,
    );
  });

  test("every column written is a column of DataStoreFinding", async () => {
    const columns: Set<string> = new Set(
      Object.keys(getTableColumns(new DataStoreFinding())),
    );

    await record({
      result: resultOf({
        locations: [
          location("public.users.email", [classification("email-address")]),
        ],
      }),
    });
    await record({
      result: resultOf({
        locations: [
          location("public.users.email", [classification("email-address")]),
        ],
      }),
    });

    const written: JSONObject = (
      updateSpy.mock.calls[0]![0] as { data: JSONObject }
    ).data;

    for (const column of Object.keys(written)) {
      expect({ column, isAColumn: columns.has(column) }).toEqual({
        column,
        isAColumn: true,
      });
    }

    for (const column of [
      "findingKey",
      "dataTypeId",
      "location",
      "firstSeenAt",
    ]) {
      expect(columns.has(column)).toBe(true);
    }
  });

  test("samples are masked, kept only when the project allows it, and no raw value is ever written", async () => {
    const random: SeededRandom = seededRandom(4242);
    const emails: Array<string> = [];
    const cards: Array<string> = [];

    // Local parts nothing else written could contain, so any match is a leak.
    for (let index: number = 0; index < 12; index++) {
      emails.push(`zq${100000 + random(900000)}.${index}@acme-shop.io`);
      cards.push(cardNumber(random));
    }

    const emailFindings: Array<FieldClassification> = classifyField(
      "customer_email",
      emails,
    );
    const cardFindings: Array<FieldClassification> = classifyField(
      "card_number",
      cards,
    );

    expect(
      emailFindings.map((found: FieldClassification) => {
        return found.dataTypeId;
      }),
    ).toContain("email-address");
    expect(
      cardFindings.map((found: FieldClassification) => {
        return found.dataTypeId;
      }),
    ).toContain("credit-card-number");

    const result: ContentScanResult = resultOf({
      locations: [
        location("crm.customers.email", emailFindings),
        location("crm.customers.card_number", cardFindings),
      ],
      readLog: ["crm.customers"],
      rowsRead: 12,
    });

    await record({ result, keepMaskedSamples: true });

    const kept: Array<string> = table.flatMap((finding: DataStoreFinding) => {
      return finding.maskedSamples || [];
    });

    expect(kept.length).toBeGreaterThan(0);

    // The same findings again, now with the project keeping no samples.
    await record({ result, keepMaskedSamples: false });

    for (const finding of table) {
      expect(finding.maskedSamples).toEqual([]);
    }

    const everythingWritten: string = JSON.stringify([
      createSpy.mock.calls,
      updateSpy.mock.calls,
      scanSpy.mock.calls,
      storeUpdateSpy.mock.calls,
      queueSpy.mock.calls,
      kept,
    ]);

    for (const raw of [...emails, ...cards]) {
      for (let start: number = 0; start + 8 <= raw.length; start++) {
        expect({
          raw,
          window: raw.slice(start, start + 8),
          written: everythingWritten.includes(raw.slice(start, start + 8)),
        }).toEqual({
          raw,
          window: raw.slice(start, start + 8),
          written: false,
        });
      }
    }
  });

  test("the same data type at the same location twice in one scan is one finding", async () => {
    const output: RecordContentScanOutput = await record({
      result: resultOf({
        locations: [
          location("public.users.email", [
            classification("email-address", { matchCount: 3 }),
          ]),
          location("public.users.email", [
            classification("email-address", { matchCount: 9 }),
          ]),
        ],
      }),
    });

    expect(output.findingsWritten).toBe(1);
    expect(table).toHaveLength(1);
    expect(table[0]!.matchCount).toBe(9);
  });

  test("existing findings are looked up 500 keys at a time", async () => {
    const locations: Array<LocationFindings> = [];

    for (let index: number = 0; index < 1200; index++) {
      locations.push(
        location(`exports/part-${index}.csv`, [
          classification("email-address"),
        ]),
      );
    }

    await record({ result: resultOf({ locations }) });

    const lookups: Array<Array<string>> = keyLookups();

    expect(
      lookups.map((keys: Array<string>): number => {
        return keys.length;
      }),
    ).toEqual([500, 500, 200]);
    expect(lookups.flat()).toEqual(
      locations.map((found: LocationFindings): string => {
        return getFindingKey("email-address", found.location);
      }),
    );
  });

  test("one scan writes at most 2000 findings", async () => {
    const locations: Array<LocationFindings> = [];

    for (let index: number = 0; index < 700; index++) {
      locations.push(
        location(`events/day-${index}.json`, [
          classification("email-address"),
          classification("phone-number"),
          classification("ip-address"),
        ]),
      );
    }

    const output: RecordContentScanOutput = await record({
      result: resultOf({ locations }),
    });

    expect(output.findingsWritten).toBe(MAX_FINDINGS_PER_STORE);
    expect(table).toHaveLength(MAX_FINDINGS_PER_STORE);
    expect(writtenScan().findingsFound).toBe(MAX_FINDINGS_PER_STORE);
  });

  test("a finding that cannot be written is logged and not counted; the others are written", async () => {
    createSpy.mockImplementation((async (
      createBy: CreateBy<DataStoreFinding>,
    ): Promise<DataStoreFinding> => {
      if (createBy.data.dataTypeId === "phone-number") {
        throw new Error("value too long for type character varying(100)");
      }

      createBy.data.id = ObjectID.generate();
      table.push(createBy.data);
      return createBy.data;
    }) as never);

    const output: RecordContentScanOutput = await record({
      result: resultOf({
        locations: [
          location("public.users.contact", [
            classification("phone-number"),
            classification("email-address"),
          ]),
        ],
      }),
    });

    expect(output.findingsWritten).toBe(1);
    expect(
      table.map((finding: DataStoreFinding) => {
        return finding.dataTypeId;
      }),
    ).toEqual(["email-address"]);
    expect(errorSpy).toHaveBeenCalledWith(
      `DataSecurity: could not write finding phone-number|public.users.contact of store ${STORE_ID.toString()}:`,
    );
    expect(writtenScan().findingsFound).toBe(1);
  });

  test("ids, locations and names longer than their columns are cut to fit", async () => {
    const longType: string = `custom:${"t".repeat(150)}`;
    const longLocation: string = `exports/${"p".repeat(700)}`;

    await record({
      customDataTypes: new Map([
        [
          longType,
          {
            name: "N".repeat(150),
            category: DataCategory.BusinessConfidential,
            sensitivity: DataSensitivity.Internal,
          },
        ],
      ]),
      result: resultOf({
        locations: [location(longLocation, [classification(longType)])],
      }),
    });

    const finding: DataStoreFinding = table[0]!;

    expect(finding.dataTypeId).toBe(longType.slice(0, 100));
    expect(finding.location).toBe(longLocation.slice(0, 500));
    expect(finding.findingKey).toBe(getFindingKey(longType, longLocation));
    expect(finding.findingKey).toHaveLength(500);
    expect(finding.dataTypeName).toBe("N".repeat(100));
  });
});

describe("recordContentScan: the scan row", () => {
  test("says what was read, how it ended, how long it took and what was found", async () => {
    const readLog: Array<string> = [];
    const warnings: Array<string> = [];

    for (let index: number = 0; index < 250; index++) {
      readLog.push(`exports/2026/10/object-${index}-${"o".repeat(400)}.csv`);
    }

    for (let index: number = 0; index < 60; index++) {
      warnings.push(`Could not read object ${index}: ${"w".repeat(600)}`);
    }

    const output: RecordContentScanOutput = await record({
      probeId: PROBE_ID,
      result: resultOf({
        locations: [
          location("public.users.email", [classification("email-address")]),
        ],
        readLog,
        warnings,
        objectsRead: 250,
        rowsRead: 9000,
        bytesRead: 52428800,
        isComplete: true,
      }),
    });

    const scan: DataSecurityScan = writtenScan();

    expect(output.scanId?.toString()).toBe(scan.id!.toString());
    expect(scan.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(scan.dataStoreId?.toString()).toBe(STORE_ID.toString());
    expect(scan.probeId?.toString()).toBe(PROBE_ID.toString());
    expect(scan.kind).toBe(DataSecurityScanKind.Content);
    expect(scan.status).toBe(DataSecurityScanStatus.Succeeded);
    expect(scan.startedAt).toEqual(STARTED_AT);
    expect(scan.finishedAt).toEqual(NOW);
    expect(scan.durationInMs).toBe(90 * 1000);
    expect(scan.objectsRead).toBe(250);
    expect(scan.rowsRead).toBe(9000);
    expect(scan.bytesRead).toBe(52428800);
    expect(scan.findingsFound).toBe(1);
    expect(scan.readLog).toHaveLength(MAX_READ_LOG_ENTRIES);
    expect(scan.readLog![0]).toBe(readLog[0]!.slice(0, 300));
    expect(scan.warnings).toHaveLength(50);
    expect(scan.warnings![0]).toBe(warnings[0]!.slice(0, 500));
    expect(
      (scanSpy.mock.calls[0]![0] as CreateBy<DataSecurityScan>).props,
    ).toEqual({ isRoot: true });
  });

  test("a scan that could not read everything partly succeeded", async () => {
    await record({
      kind: DataSecurityScanKind.Telemetry,
      result: resultOf({ isComplete: false }),
    });

    expect(writtenScan().status).toBe(DataSecurityScanStatus.PartlySucceeded);
    expect(writtenScan().kind).toBe(DataSecurityScanKind.Telemetry);
    expect(writtenScan().probeId).toBeUndefined();
    expect(storeWrite()["contentScanStatus"]).toBe(
      DataSecurityScanStatus.PartlySucceeded,
    );
  });

  test("a scan that seems to end before it started is never a negative duration", async () => {
    await record({ startedAt: new Date(NOW.getTime() + 5000) });

    expect(writtenScan().durationInMs).toBe(0);
  });

  test("a scan row that cannot be written is logged; the findings, the store and the evaluation still happen", async () => {
    scanSpy.mockRejectedValue(new Error("Postgres went away"));

    const output: RecordContentScanOutput = await record({
      result: resultOf({
        locations: [
          location("public.users.email", [classification("email-address")]),
        ],
      }),
    });

    expect(output).toEqual({ scanId: null, findingsWritten: 1 });
    expect(errorSpy).toHaveBeenCalledWith(
      "DataSecurity: could not record a scan:",
    );
    expect(storeUpdateSpy).toHaveBeenCalledTimes(1);
    expect(queueSpy).toHaveBeenCalledTimes(1);
  });
});

describe("recordContentScan: the store", () => {
  test("notes when it was scanned, how it ended, when it is due next and how many records it holds", async () => {
    await record({
      contentScanIntervalInHours: 6,
      result: resultOf({ estimatedRecords: 1234.6 }),
    });

    expect(
      (storeUpdateSpy.mock.calls[0]![0] as { id: ObjectID }).id.toString(),
    ).toBe(STORE_ID.toString());
    expect(storeWrite()).toMatchObject({
      contentScannedAt: NOW,
      contentScanStatus: DataSecurityScanStatus.Succeeded,
      nextContentScanAt: OneUptimeDate.addRemoveHours(NOW, 6),
      estimatedRecords: 1235,
    });
    expect((storeWrite()["nextContentScanAt"] as Date).getTime()).toBe(
      NOW.getTime() + 6 * 60 * 60 * 1000,
    );
  });

  test("a scan with no estimate leaves the store's own", async () => {
    await record();

    expect(Object.keys(storeWrite())).not.toContain("estimatedRecords");
  });

  test("the scan's fingerprints join the store's, a data type's newest sketch winning", async () => {
    store!.fingerprints = {
      "email-address": [1, 2, 3],
      "phone-number": [4, 5, 6],
    };

    await record({
      result: resultOf({
        fingerprints: { "email-address": [7, 8, 9], "us-ssn": [10, 11, 12] },
      }),
    });

    expect(storeWrite()["fingerprints"]).toEqual({
      "email-address": [7, 8, 9],
      "phone-number": [4, 5, 6],
      "us-ssn": [10, 11, 12],
    });
  });

  test("keeps what the next scan needs, and at most 50 plain-text password fields", async () => {
    const fields: Array<string> = [];

    for (let index: number = 0; index < 60; index++) {
      fields.push(`app.users_${index}.password`);
    }

    await record({
      result: resultOf({
        nextState: {
          "exports/": "2026-10-27T00:00:00.000Z",
          tables: ["users"],
        },
        plaintextPasswordFields: fields,
      }),
    });

    expect(storeWrite()["contentScanState"]).toEqual({
      "exports/": "2026-10-27T00:00:00.000Z",
      tables: ["users"],
      plaintextPasswordFields: fields.slice(0, 50),
    });
  });

  /*
   * A store you run, asked at its own address with its scan (#11140): what
   * it answered is its posture, read now, so the evaluation the scan queues
   * works out its exposure from it.
   */
  test("what a store you run answered without credentials is its posture, read now", async () => {
    const posture: DataStorePostureFacts = {
      readAt: "2026-11-27T08:00:00.000Z",
      readFrom: DataStorePostureReadFrom.Network,
      anonymousRead: false,
      anonymousWrite: false,
      publicNetworkAccess: null,
      unknowableFacts: ["publicNetworkAccess"],
    };

    await record({ result: resultOf({ posture }) });

    expect(storeWrite()["posture"]).toEqual(posture);
    expect(storeWrite()["configurationReadAt"]).toEqual(NOW);
    // Read before the evaluation that works its exposure out.
    expect(queueSpy).toHaveBeenCalledTimes(1);
  });

  test("a scan that asked nothing leaves the store's posture, and when it was read, as they were", async () => {
    await record();

    expect(Object.keys(storeWrite())).not.toContain("posture");
    expect(Object.keys(storeWrite())).not.toContain("configurationReadAt");
  });

  test("a store that is gone is not written", async () => {
    store = null;

    const output: RecordContentScanOutput = await record();

    expect(storeUpdateSpy).not.toHaveBeenCalled();
    expect(output.scanId).not.toBeNull();
    expect(queueSpy).toHaveBeenCalledTimes(1);
  });

  test("every column written to the store is a column of DataStore", async () => {
    const columns: Set<string> = new Set(
      Object.keys(getTableColumns(new DataStore())),
    );

    await record({ result: resultOf({ estimatedRecords: 10 }) });

    for (const column of Object.keys(storeWrite())) {
      expect({ column, isAColumn: columns.has(column) }).toEqual({
        column,
        isAColumn: true,
      });
    }
  });
});

describe("recordContentScan: old findings and the evaluation", () => {
  function oldFinding(daysAgo: number | null): DataStoreFinding {
    const finding: DataStoreFinding = new DataStoreFinding(ObjectID.generate());
    finding.dataStoreId = STORE_ID;
    finding.findingKey = `email-address|old-${String(daysAgo)}`;

    if (daysAgo !== null) {
      finding.lastSeenAt = new Date(NOW.getTime() - daysAgo * DAY_IN_MS);
    }

    table.push(finding);
    return finding;
  }

  test("findings unseen for 90 days are deleted; newer ones, and undated ones, are kept", async () => {
    const ancient: DataStoreFinding = oldFinding(120);
    oldFinding(89);
    oldFinding(null);

    await record({
      result: resultOf({
        locations: [
          location("public.users.email", [classification("email-address")]),
        ],
      }),
    });

    expect(deleteSpy).toHaveBeenCalledTimes(1);
    expect(
      (deleteSpy.mock.calls[0]![0] as { id: ObjectID }).id.toString(),
    ).toBe(ancient.id!.toString());
    expect(
      (deleteSpy.mock.calls[0]![0] as { props: JSONObject }).props,
    ).toEqual({ isRoot: true });
    expect(
      table
        .map((finding: DataStoreFinding): string => {
          return finding.findingKey || "";
        })
        .sort(),
    ).toEqual([
      "email-address|old-89",
      "email-address|old-null",
      "email-address|public.users.email",
    ]);

    const prune: FindByArgument | undefined = findSpy.mock.calls
      .map((call: Array<unknown>): FindByArgument => {
        return call[0] as FindByArgument;
      })
      .find((findBy: FindByArgument) => {
        return !findBy.query["findingKey"];
      });

    expect(prune?.limit).toBe(MAX_FINDINGS_PER_STORE);
  });

  test("a failure while pruning is logged and does not fail the scan", async () => {
    oldFinding(200);
    deleteSpy.mockRejectedValue(new Error("Postgres went away"));

    await expect(record()).resolves.toMatchObject({ findingsWritten: 0 });
    expect(errorSpy).toHaveBeenCalledWith(
      "DataSecurity: could not prune old findings:",
    );
    expect(queueSpy).toHaveBeenCalledTimes(1);
  });

  test("queues the project's evaluation, last", async () => {
    await record({
      result: resultOf({
        locations: [
          location("public.users.email", [classification("email-address")]),
        ],
      }),
    });

    expect(queueSpy).toHaveBeenCalledTimes(1);

    const call: Array<unknown> = queueSpy.mock.calls[0]!;

    expect(call[0]).toBe(QueueName.Worker);
    expect(call[2]).toBe(DATA_SECURITY_EVALUATE_PROJECT_JOB);
    expect(call[3]).toEqual({ projectId: PROJECT_ID.toString() });
    expect(queueSpy.mock.invocationCallOrder[0]!).toBeGreaterThan(
      storeUpdateSpy.mock.invocationCallOrder[0]!,
    );
  });

  test("a scan that found nothing looks nothing up, but still records the scan and queues the evaluation", async () => {
    const output: RecordContentScanOutput = await record({
      result: resultOf({
        locations: [location("public.users.notes", [])],
        readLog: ["public.users"],
      }),
    });

    expect(output.findingsWritten).toBe(0);
    expect(keyLookups()).toEqual([]);
    expect(createSpy).not.toHaveBeenCalled();
    expect(writtenScan().findingsFound).toBe(0);
    expect(queueSpy).toHaveBeenCalledTimes(1);
  });
});

describe("recordFailedScan", () => {
  test("records why a scan could not run, Failed by default, and tells the store", async () => {
    await DataSecurityFindingWriter.recordFailedScan({
      projectId: PROJECT_ID,
      dataStoreId: STORE_ID,
      probeId: PROBE_ID,
      kind: DataSecurityScanKind.Content,
      startedAt: STARTED_AT,
      errorMessage: `AccessDenied: ${"e".repeat(700)}`,
    });

    const scan: DataSecurityScan = writtenScan();

    expect(scan.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(scan.dataStoreId?.toString()).toBe(STORE_ID.toString());
    expect(scan.probeId?.toString()).toBe(PROBE_ID.toString());
    expect(scan.cloudConnectionId).toBeUndefined();
    expect(scan.kind).toBe(DataSecurityScanKind.Content);
    expect(scan.status).toBe(DataSecurityScanStatus.Failed);
    expect(scan.startedAt).toEqual(STARTED_AT);
    expect(scan.finishedAt).toEqual(NOW);
    expect(scan.durationInMs).toBe(90 * 1000);
    expect(scan.errorMessage).toHaveLength(500);
    expect(scan.errorMessage!.startsWith("AccessDenied: ")).toBe(true);
    expect(storeUpdateSpy.mock.calls[0]![0]).toEqual({
      id: STORE_ID,
      data: { contentScanStatus: DataSecurityScanStatus.Failed },
    });
  });

  test("a scan that was skipped says so", async () => {
    await DataSecurityFindingWriter.recordFailedScan({
      projectId: PROJECT_ID,
      dataStoreId: STORE_ID,
      kind: DataSecurityScanKind.Content,
      startedAt: STARTED_AT,
      errorMessage:
        "Content scanning needs the connection's content permission.",
      status: DataSecurityScanStatus.Skipped,
    });

    expect(writtenScan().status).toBe(DataSecurityScanStatus.Skipped);
    expect(storeWrite()).toEqual({
      contentScanStatus: DataSecurityScanStatus.Skipped,
    });
  });

  test("a connection's failed read is recorded on the connection, with no store to tell", async () => {
    const connectionId: ObjectID = ObjectID.generate();

    await DataSecurityFindingWriter.recordFailedScan({
      projectId: PROJECT_ID,
      cloudConnectionId: connectionId,
      kind: DataSecurityScanKind.Configuration,
      startedAt: STARTED_AT,
      errorMessage: "The role cannot be assumed.",
    });

    expect(writtenScan().cloudConnectionId?.toString()).toBe(
      connectionId.toString(),
    );
    expect(writtenScan().dataStoreId).toBeUndefined();
    expect(storeUpdateSpy).not.toHaveBeenCalled();
    // Nothing said how many requests it sent: nothing is kept (#12357).
    expect(writtenScan().requestsMade).toBeUndefined();
  });

  test("a failed read keeps how many requests it sent the cloud before it failed, none included", async () => {
    await DataSecurityFindingWriter.recordFailedScan({
      projectId: PROJECT_ID,
      cloudConnectionId: ObjectID.generate(),
      kind: DataSecurityScanKind.Configuration,
      startedAt: STARTED_AT,
      errorMessage: "The read ran out of time.",
      requestsMade: 4812,
    });

    expect(writtenScan().requestsMade).toBe(4812);

    scanSpy.mockClear();
    await DataSecurityFindingWriter.recordFailedScan({
      projectId: PROJECT_ID,
      cloudConnectionId: ObjectID.generate(),
      kind: DataSecurityScanKind.Configuration,
      startedAt: STARTED_AT,
      errorMessage: "The connection's secret has expired.",
      requestsMade: 0,
    });

    expect(writtenScan().requestsMade).toBe(0);
  });

  test("a failed read of only some accounts says which, so it counts for them alone; one of every account names none (#12625)", async () => {
    await DataSecurityFindingWriter.recordFailedScan({
      projectId: PROJECT_ID,
      cloudConnectionId: ObjectID.generate(),
      kind: DataSecurityScanKind.Configuration,
      startedAt: STARTED_AT,
      errorMessage: "The role cannot be assumed.",
      accountScope: ["111111111111", "222222222222"],
    });

    expect(writtenScan().accountScope).toEqual([
      "111111111111",
      "222222222222",
    ]);

    for (const accountScope of [undefined, []]) {
      scanSpy.mockClear();
      await DataSecurityFindingWriter.recordFailedScan({
        projectId: PROJECT_ID,
        cloudConnectionId: ObjectID.generate(),
        kind: DataSecurityScanKind.Configuration,
        startedAt: STARTED_AT,
        errorMessage: "The role cannot be assumed.",
        accountScope,
      });

      // No scope: a read of every account, which the day's schedule counts.
      expect(writtenScan().accountScope).toBeUndefined();
    }
  });

  test("a failure to record it is logged, never thrown", async () => {
    scanSpy.mockRejectedValue(new Error("Postgres went away"));

    await expect(
      DataSecurityFindingWriter.recordFailedScan({
        projectId: PROJECT_ID,
        dataStoreId: STORE_ID,
        kind: DataSecurityScanKind.Content,
        startedAt: STARTED_AT,
        errorMessage: "The scan failed.",
      }),
    ).resolves.toBeUndefined();
    expect(errorSpy).toHaveBeenCalledWith(
      "DataSecurity: could not record a failed scan:",
    );
    expect(storeUpdateSpy).not.toHaveBeenCalled();
  });
});

/*
 * ---------------------------------------------------------------------------
 * OneUptime AI's suggestions, and a person's confirmation
 * ---------------------------------------------------------------------------
 */

function unplaced(where: string, shape: string = "AA-999999"): UnplacedField {
  return {
    location: where,
    locationKind: DataStoreLocationKind.Column,
    neighbours: ["email"],
    shapes: [{ shape, share: 1 }],
    valueCount: 20,
    averageLength: 9,
  };
}

function suggestionAt(
  where: string,
  dataTypeId: string,
  reason?: string | undefined,
): LocationFindings {
  return location(where, [
    classification(dataTypeId, {
      matchCount: 0,
      testValueCount: 0,
      confidence: DataConfidence.Low,
      maskedSamples: [],
      distinctValues: 0,
      matchRatio: 0,
      valuesWithMatch: 0,
      nameHinted: false,
      isAiSuggested: true,
      aiReason: reason,
    }),
  ]);
}

function existingFinding(
  dataTypeId: string,
  where: string,
  overrides: Partial<DataStoreFinding> = {},
): DataStoreFinding {
  const finding: DataStoreFinding = new DataStoreFinding(ObjectID.generate());
  finding.dataStoreId = STORE_ID;
  finding.projectId = PROJECT_ID;
  finding.findingKey = getFindingKey(dataTypeId, where);
  finding.dataTypeId = dataTypeId;
  finding.location = where;
  finding.confidence = DataConfidence.Low;
  finding.matchCount = 0;
  finding.isAiSuggested = false;
  finding.isConfirmed = false;
  finding.firstSeenAt = NOW;
  finding.lastSeenAt = NOW;

  for (const [column, value] of Object.entries(overrides)) {
    finding.setColumnValue(column, value as never);
  }

  table.push(finding);
  return finding;
}

function suggestionsQueued(): Array<Array<unknown>> {
  return queueSpy.mock.calls.filter((call: Array<unknown>) => {
    return call[2] === DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB;
  });
}

// OneUptime AI's verdicts on the findings that wait for a person (#10372).
function verdictsQueued(): Array<Array<unknown>> {
  return queueSpy.mock.calls.filter((call: Array<unknown>) => {
    return call[2] === DATA_SECURITY_JUDGE_FINDINGS_JOB;
  });
}

function storeWritesOfFieldSuggestions(): Array<unknown> {
  return storeUpdateSpy.mock.calls
    .map((call: Array<unknown>): unknown => {
      return (call[0] as { data: JSONObject }).data["fieldSuggestionState"];
    })
    .filter((state: unknown): boolean => {
      return state !== undefined;
    });
}

// A scan that placed its one field: an email address, written as a finding.
function emailFound(): Array<LocationFindings> {
  return [location("public.users.email", [classification("email-address")])];
}

describe("recordContentScan: the fields no detector placed", () => {
  test("with Enable AI on, they are kept on the store and OneUptime AI is asked about them, after the evaluation", async () => {
    const aiSpy: jest.SpyInstance = jest
      .spyOn(AIService, "isProjectAIEnabled")
      .mockResolvedValue(true);
    const fields: Array<UnplacedField> = [
      unplaced("public.customers.kundennr"),
      unplaced("public.customers.steuer_ref", "99/999/99999"),
    ];

    await record({ result: resultOf({ unplacedFields: fields }) });

    expect(aiSpy).toHaveBeenCalledWith(PROJECT_ID);
    expect(storeWrite()["fieldSuggestionState"]).toEqual({
      pending: fields,
      scannedAt: NOW.toISOString(),
      answers: {},
    });

    const queued: Array<Array<unknown>> = suggestionsQueued();

    expect(queued).toHaveLength(1);
    expect(queued[0]![3]).toEqual({
      projectId: PROJECT_ID.toString(),
      dataStoreId: STORE_ID.toString(),
    });
    // Deduplicated by the store: a second scan before it runs asks once.
    expect(queued[0]![4]).toMatchObject({
      deduplication: { id: `data-security-suggest-${STORE_ID.toString()}` },
    });
    expect(queueSpy.mock.calls[0]![2]).toBe(DATA_SECURITY_EVALUATE_PROJECT_JOB);
  });

  test("the answers of earlier scans stay with the new fields; those a month old go", async () => {
    jest.spyOn(AIService, "isProjectAIEnabled").mockResolvedValue(true);
    const recent: string = new Date(
      NOW.getTime() - 3 * DAY_IN_MS,
    ).toISOString();
    const old: string = new Date(NOW.getTime() - 31 * DAY_IN_MS).toISOString();
    store!.fieldSuggestionState = {
      pending: [unplaced("public.customers.gone")] as unknown as JSONObject[],
      answers: {
        recent: { at: recent, dataTypeId: "customer-id", reason: "Kunde." },
        old: { at: old },
      },
    };

    await record({
      result: resultOf({
        unplacedFields: [unplaced("public.customers.kundennr")],
      }),
    });

    expect(storeWrite()["fieldSuggestionState"]).toEqual({
      pending: [unplaced("public.customers.kundennr")],
      scannedAt: NOW.toISOString(),
      answers: {
        recent: { at: recent, dataTypeId: "customer-id", reason: "Kunde." },
      },
    });
  });

  test("with Enable AI off, nothing is kept and nothing is asked", async () => {
    jest.spyOn(AIService, "isProjectAIEnabled").mockResolvedValue(false);

    await record({
      result: resultOf({
        unplacedFields: [unplaced("public.customers.kundennr")],
      }),
    });

    expect(storeWrite()["fieldSuggestionState"]).toBeUndefined();
    expect(suggestionsQueued()).toEqual([]);
  });

  /*
   * A scan that wrote findings reads the switch for OneUptime AI's verdicts
   * on them (#10372) even when it placed every field: the switch is read
   * once, and nothing is asked about fields.
   */
  test("a scan that placed every field asks nothing about fields, and reads the switch once, for its findings' verdicts", async () => {
    const aiSpy: jest.SpyInstance = jest
      .spyOn(AIService, "isProjectAIEnabled")
      .mockResolvedValue(true);

    await record({ result: resultOf({ locations: emailFound() }) });

    expect(aiSpy).toHaveBeenCalledTimes(1);
    expect(aiSpy).toHaveBeenCalledWith(PROJECT_ID);
    expect(suggestionsQueued()).toEqual([]);
    expect(storeWritesOfFieldSuggestions()).toEqual([]);
    expect(verdictsQueued()).toHaveLength(1);
  });

  test("a scan that found nothing and left nothing unplaced asks nothing, and does not read the switch", async () => {
    const aiSpy: jest.SpyInstance = jest
      .spyOn(AIService, "isProjectAIEnabled")
      .mockResolvedValue(true);

    await record({ result: { ...resultOf(), unplacedFields: undefined } });
    await record({ result: resultOf() });

    expect(aiSpy).not.toHaveBeenCalled();
    expect(suggestionsQueued()).toEqual([]);
    expect(verdictsQueued()).toEqual([]);
    expect(storeWritesOfFieldSuggestions()).toEqual([]);
  });
});

describe("recordContentScan: OneUptime AI's verdicts on what a scan found (#10372)", () => {
  test("with Enable AI on, a scan's findings are judged once for the store, a little after the evaluation", async () => {
    jest.spyOn(AIService, "isProjectAIEnabled").mockResolvedValue(true);

    await record({ result: resultOf({ locations: emailFound() }) });

    const queued: Array<Array<unknown>> = verdictsQueued();

    expect(queued).toHaveLength(1);
    expect(queued[0]![0]).toBe(QueueName.Worker);
    expect(queued[0]![3]).toEqual({
      projectId: PROJECT_ID.toString(),
      dataStoreId: STORE_ID.toString(),
    });
    // Deduplicated by the store, and run a little later: one ask for scans close together.
    expect(queued[0]![4]).toMatchObject({
      deduplication: { id: `data-security-judge-${STORE_ID.toString()}` },
      delayInMs: JUDGE_FINDINGS_DELAY_IN_MS,
    });
    expect(queueSpy.mock.calls[0]![2]).toBe(DATA_SECURITY_EVALUATE_PROJECT_JOB);
  });

  test("with Enable AI off, the findings wait for a person and nothing is asked", async () => {
    jest.spyOn(AIService, "isProjectAIEnabled").mockResolvedValue(false);

    await record({ result: resultOf({ locations: emailFound() }) });

    expect(findingAt("email-address", "public.users.email")).toBeTruthy();
    expect(verdictsQueued()).toEqual([]);
    expect(suggestionsQueued()).toEqual([]);
  });

  test("a scan that wrote findings and left fields unplaced reads the switch once, and asks about both", async () => {
    const aiSpy: jest.SpyInstance = jest
      .spyOn(AIService, "isProjectAIEnabled")
      .mockResolvedValue(true);

    await record({
      result: resultOf({
        locations: emailFound(),
        unplacedFields: [unplaced("public.customers.kundennr")],
      }),
    });

    expect(aiSpy).toHaveBeenCalledTimes(1);
    expect(suggestionsQueued()).toHaveLength(1);
    expect(verdictsQueued()).toHaveLength(1);
    expect(storeWritesOfFieldSuggestions()).toHaveLength(1);
  });

  test("a scan whose findings could not be queued for verdicts still records the scan, and says why in the log", async () => {
    jest.spyOn(AIService, "isProjectAIEnabled").mockResolvedValue(true);
    queueSpy.mockImplementation((async (
      _queue: unknown,
      _id: unknown,
      jobName: unknown,
    ) => {
      if (jobName === DATA_SECURITY_JUDGE_FINDINGS_JOB) {
        throw new Error("Redis is away");
      }
    }) as never);

    const output: RecordContentScanOutput = await record({
      result: resultOf({ locations: emailFound() }),
    });

    expect(output.findingsWritten).toBe(1);
    expect(output.scanId).not.toBeNull();
    expect(
      errorSpy.mock.calls.some((call: Array<unknown>): boolean => {
        return String(call[0]).includes(
          "OneUptime AI's verdicts on the findings",
        );
      }),
    ).toBe(true);
  });
});

describe("recordFieldSuggestions", () => {
  function suggest(
    locations: Array<LocationFindings>,
    customDataTypes?: ReadonlyMap<string, CustomDataTypeSummary> | undefined,
  ): Promise<number> {
    return DataSecurityFindingWriter.recordFieldSuggestions({
      projectId: PROJECT_ID,
      dataStoreId: STORE_ID,
      locations,
      customDataTypes,
      now: NOW,
    });
  }

  test("a suggestion is a Low finding that matched no value, OneUptime AI's, with its reason and no sample", async () => {
    const written: number = await suggest([
      suggestionAt(
        "public.customers.steuer_ref",
        "de-tax-id",
        "Steuer means tax in German and the values look like tax numbers.",
      ),
    ]);

    expect(written).toBe(1);

    const finding: DataStoreFinding = findingAt(
      "de-tax-id",
      "public.customers.steuer_ref",
    );

    expect(finding.isAiSuggested).toBe(true);
    expect(finding.aiReason).toBe(
      "Steuer means tax in German and the values look like tax numbers.",
    );
    expect(finding.confidence).toBe(DataConfidence.Low);
    expect(finding.matchCount).toBe(0);
    expect(finding.matchPercent).toBe(0);
    expect(finding.maskedSamples).toEqual([]);
    expect(finding.projectId?.toString()).toBe(PROJECT_ID.toString());
    // Not the scan's: the evaluation of a scan is not queued for it here.
    expect(queueSpy).not.toHaveBeenCalled();
  });

  test("a custom data type is named as the project named it", async () => {
    await suggest(
      [suggestionAt("public.customers.kundennr", "custom:abc")],
      new Map([
        [
          "custom:abc",
          {
            name: "Kundennummer",
            category: DataCategory.ContactAndIdentity,
            sensitivity: DataSensitivity.Confidential,
          },
        ],
      ]),
    );

    expect(
      findingAt("custom:abc", "public.customers.kundennr").dataTypeName,
    ).toBe("Kundennummer");
  });

  test("never takes the place of a detector's finding", async () => {
    const detector: DataStoreFinding = existingFinding(
      "email-address",
      "public.customers.contact",
      { matchCount: 40, confidence: DataConfidence.High },
    );

    const written: number = await suggest([
      suggestionAt("public.customers.contact", "email-address", "Contact."),
    ]);

    expect(written).toBe(0);
    expect(updateSpy).not.toHaveBeenCalled();
    expect(detector.isAiSuggested).toBe(false);
    expect(detector.matchCount).toBe(40);
    expect(detector.confidence).toBe(DataConfidence.High);
  });

  test("written again, it is seen again and keeps its reason when none is given", async () => {
    const earlier: DataStoreFinding = existingFinding(
      "de-tax-id",
      "public.customers.steuer_ref",
      {
        isAiSuggested: true,
        aiReason: "Steuer means tax.",
        lastSeenAt: new Date(NOW.getTime() - 10 * DAY_IN_MS),
      },
    );

    await suggest([suggestionAt("public.customers.steuer_ref", "de-tax-id")]);

    expect(earlier.aiReason).toBe("Steuer means tax.");
    expect(earlier.lastSeenAt).toEqual(NOW);
    expect(
      (updateSpy.mock.calls[0]![0] as { data: JSONObject }).data,
    ).not.toHaveProperty("aiReason");
  });

  test("a suggestion a person confirmed keeps its High confidence", async () => {
    const confirmed: DataStoreFinding = existingFinding(
      "de-tax-id",
      "public.customers.steuer_ref",
      {
        isAiSuggested: true,
        isConfirmed: true,
        confidence: DataConfidence.High,
      },
    );

    await suggest([suggestionAt("public.customers.steuer_ref", "de-tax-id")]);

    expect(confirmed.confidence).toBe(DataConfidence.High);
    expect(confirmed.isConfirmed).toBe(true);
    expect(confirmed.lastSeenAt).toEqual(NOW);
  });
});

describe("recordContentScan: a person's confirmation, and a detector after a suggestion", () => {
  test("a finding a person confirmed stays High when a scan finds it Low again", async () => {
    const confirmed: DataStoreFinding = existingFinding(
      "iban",
      "public.payouts.account",
      { isConfirmed: true, confidence: DataConfidence.High, matchCount: 2 },
    );

    await record({
      result: resultOf({
        locations: [
          location("public.payouts.account", [
            classification("iban", {
              confidence: DataConfidence.Low,
              matchCount: 3,
            }),
          ]),
        ],
      }),
    });

    const update: JSONObject = (
      updateSpy.mock.calls[0]![0] as { data: JSONObject }
    ).data;

    expect(update).not.toHaveProperty("confidence");
    expect(update["matchCount"]).toBe(3);
    expect(confirmed.confidence).toBe(DataConfidence.High);
    expect(confirmed.matchCount).toBe(3);
  });

  test("a finding nobody confirmed takes the confidence the scan gives it", async () => {
    const finding: DataStoreFinding = existingFinding(
      "iban",
      "public.payouts.account",
      { confidence: DataConfidence.High, matchCount: 2 },
    );

    await record({
      result: resultOf({
        locations: [
          location("public.payouts.account", [
            classification("iban", { confidence: DataConfidence.Low }),
          ]),
        ],
      }),
    });

    expect(finding.confidence).toBe(DataConfidence.Low);
  });

  test("a detector that finds what OneUptime AI suggested makes the finding its own", async () => {
    const suggested: DataStoreFinding = existingFinding(
      "de-tax-id",
      "public.customers.steuer_ref",
      { isAiSuggested: true, aiReason: "Steuer means tax." },
    );

    await record({
      result: resultOf({
        locations: [
          location("public.customers.steuer_ref", [
            classification("de-tax-id", { matchCount: 18 }),
          ]),
        ],
      }),
    });

    expect(suggested.isAiSuggested).toBe(false);
    expect(suggested.aiReason).toBeNull();
    expect(suggested.matchCount).toBe(18);
    expect(suggested.confidence).toBe(DataConfidence.High);
  });
});

/*
 * The records a telemetry finding was found in (issue #9549): a telemetry
 * scan says, by location and data type, which records of its sample held
 * the data, and the finding keeps them, so its page reads them again.
 */
describe("recordContentScan: the records a telemetry finding was found in", () => {
  const FIRST: FindingSampleRecord = {
    time: "2026-10-27T11:59:58.123Z",
    traceId: "4bf92f3577b34da6a3ce929d0e0e4736",
    spanId: "00f067aa0ba902b7",
  };
  const SECOND: FindingSampleRecord = { time: "2026-10-27T11:41:00.000Z" };

  function telemetryLocation(
    records: Record<string, Array<FindingSampleRecord>>,
  ): LocationFindings {
    return {
      location: "body",
      locationKind: DataStoreLocationKind.Body,
      classifications: [
        classification("email-address"),
        classification("ip-address"),
      ],
      sampleRecords: records,
    };
  }

  test("a new finding keeps the records its data type was found in", async () => {
    await record({
      kind: DataSecurityScanKind.Telemetry,
      result: resultOf({
        locations: [
          telemetryLocation({
            "email-address": [FIRST, SECOND],
            "ip-address": [SECOND],
          }),
        ],
      }),
    });

    expect(findingAt("email-address", "body").sampleRecords).toEqual([
      FIRST,
      SECOND,
    ]);
    expect(findingAt("ip-address", "body").sampleRecords).toEqual([SECOND]);
  });

  test("a scan that sees it again keeps its own records in place of the last one's", async () => {
    const seen: DataStoreFinding = existingFinding("email-address", "body", {
      sampleRecords: [SECOND],
    });

    await record({
      kind: DataSecurityScanKind.Telemetry,
      result: resultOf({
        locations: [telemetryLocation({ "email-address": [FIRST] })],
      }),
    });

    expect(seen.sampleRecords).toEqual([FIRST]);
    // A type the scan found with no record of it keeps none, rather than old ones.
    expect(findingAt("ip-address", "body").sampleRecords).toEqual([]);
  });

  test("any other scan leaves a finding's records as they are", async () => {
    const seen: DataStoreFinding = existingFinding(
      "email-address",
      "public.users.email",
      { sampleRecords: [FIRST] },
    );

    await record({
      result: resultOf({
        locations: [
          location("public.users.email", [classification("email-address")]),
        ],
      }),
    });

    expect(seen.sampleRecords).toEqual([FIRST]);

    for (const call of updateSpy.mock.calls) {
      expect(
        Object.keys((call[0] as { data: JSONObject }).data).includes(
          "sampleRecords",
        ),
      ).toBe(false);
    }
  });

  test("what is kept is read as records: no value, the same record once, ten at most", async () => {
    const many: Array<FindingSampleRecord> = [];

    for (let index: number = 0; index < 14; index++) {
      many.push({ time: new Date(NOW.getTime() - index * 1000).toISOString() });
    }

    await record({
      kind: DataSecurityScanKind.Telemetry,
      result: resultOf({
        locations: [
          telemetryLocation({
            "email-address": [
              FIRST,
              FIRST,
              {
                ...SECOND,
                value: "jane.doe@acme-corp.com",
              } as unknown as FindingSampleRecord,
              ...many,
            ],
          }),
        ],
      }),
    });

    const kept: Array<FindingSampleRecord> =
      findingAt("email-address", "body").sampleRecords || [];

    expect(kept.length).toBe(MAX_FINDING_SAMPLE_RECORDS);
    expect(kept.slice(0, 2)).toEqual([FIRST, SECOND]);
    expect(JSON.stringify(kept)).not.toContain("jane.doe");
  });
});

/*
 * HOW A FINDING SAYS IT WAS FOUND ONLY WITH WHAT IS AROUND IT (#11502).
 *
 * A US ZIP code beside "zip", a lone coordinate under `lat`, a "123" under
 * `cvv`: values the Custom Regex rule Scrub It makes from a type's shapes
 * keeps. A finding says whether any of its values was found so
 * (isFoundByContext), false when none was, and keeps saying it once a scan
 * has: a later scan's sample may hold none of those values while the place
 * still sends them. A finding written before it was kept says nothing
 * (null) until its next scan.
 */
describe("recordContentScan: a finding found only with what is around it (#11502)", () => {
  function recordAt(
    where: string,
    overrides: Partial<FieldClassification> = {},
  ): Promise<RecordContentScanOutput> {
    return record({
      result: resultOf({
        locations: [
          location(where, [classification("postal-code", overrides)]),
        ],
      }),
    });
  }

  test("a new finding says whether any of its values was found so, false when none was", async () => {
    await record({
      result: resultOf({
        locations: [
          location("public.orders.notes", [
            classification("postal-code", { foundByContext: true }),
          ]),
          location("public.users.email", [classification("email-address")]),
        ],
      }),
    });

    expect(
      findingAt("postal-code", "public.orders.notes").isFoundByContext,
    ).toBe(true);
    // Known not to have been: false, never left empty.
    expect(
      findingAt("email-address", "public.users.email").isFoundByContext,
    ).toBe(false);
  });

  test("once a scan found it so, a later scan that did not leaves it so", async () => {
    await recordAt("public.orders.notes", { foundByContext: true });
    await recordAt("public.orders.notes");
    await recordAt("public.orders.notes", { foundByContext: false });

    expect(
      findingAt("postal-code", "public.orders.notes").isFoundByContext,
    ).toBe(true);

    // Each update wrote it again, as found so.
    expect(updateSpy).toHaveBeenCalledTimes(2);

    for (const call of updateSpy.mock.calls) {
      expect((call[0] as { data: JSONObject }).data["isFoundByContext"]).toBe(
        true,
      );
    }
  });

  test("a finding its shapes found until now is found so from the scan that finds it so", async () => {
    await recordAt("public.orders.notes");

    expect(
      findingAt("postal-code", "public.orders.notes").isFoundByContext,
    ).toBe(false);

    await recordAt("public.orders.notes", { foundByContext: true });

    expect(
      findingAt("postal-code", "public.orders.notes").isFoundByContext,
    ).toBe(true);
  });

  test.each([
    ["found so", true, true],
    ["by its shapes alone", undefined, false],
  ])(
    "a finding written before it was kept is told by its next scan: %s",
    async (
      _label: string,
      foundByContext: boolean | undefined,
      expected: boolean,
    ) => {
      existingFinding("postal-code", "public.orders.zip", {
        isFoundByContext: null,
      });

      await recordAt(
        "public.orders.zip",
        foundByContext === undefined ? {} : { foundByContext },
      );

      expect(table).toHaveLength(1);
      expect(
        findingAt("postal-code", "public.orders.zip").isFoundByContext,
      ).toBe(expected);
    },
  );

  test("the finding it updates is read with what it said before", async () => {
    existingFinding("postal-code", "public.orders.zip", {
      isFoundByContext: true,
    });

    await recordAt("public.orders.zip");

    const lookups: Array<FindByArgument> = findSpy.mock.calls
      .map((call: Array<unknown>): FindByArgument => {
        return call[0] as FindByArgument;
      })
      .filter((findBy: FindByArgument): boolean => {
        return Boolean(findBy.query["findingKey"]);
      });

    expect(lookups).toHaveLength(1);
    expect(lookups[0]!.select?.["isFoundByContext"]).toBe(true);
    expect(findingAt("postal-code", "public.orders.zip").isFoundByContext).toBe(
      true,
    );
  });

  test("each type at one place says it of its own values", async () => {
    await record({
      result: resultOf({
        locations: [
          location("public.orders.notes", [
            classification("postal-code", { foundByContext: true }),
            classification("geolocation"),
          ]),
        ],
      }),
    });

    expect(
      findingAt("postal-code", "public.orders.notes").isFoundByContext,
    ).toBe(true);
    expect(
      findingAt("geolocation", "public.orders.notes").isFoundByContext,
    ).toBe(false);
  });

  test("OneUptime AI's suggestion matched no value: it is never found so", async () => {
    await DataSecurityFindingWriter.recordFieldSuggestions({
      projectId: PROJECT_ID,
      dataStoreId: STORE_ID,
      locations: [suggestionAt("public.orders.ship_to", "postal-code")],
      now: NOW,
    });

    expect(
      findingAt("postal-code", "public.orders.ship_to").isFoundByContext,
    ).toBe(false);
  });

  test("a finding classified from real values says it as classifyField does", async () => {
    await record({
      result: resultOf({
        locations: [
          location(
            "public.addresses.zip",
            classifyField("public.addresses.zip", ["94107", "10001", "60614"]),
          ),
          location(
            "public.addresses.postcode",
            classifyField("public.addresses.postcode", [
              "SW1A 2AA",
              "EC1A 1BB",
            ]),
          ),
        ],
      }),
    });

    expect(
      findingAt("postal-code", "public.addresses.zip").isFoundByContext,
    ).toBe(true);
    expect(
      findingAt("postal-code", "public.addresses.postcode").isFoundByContext,
    ).toBe(false);
  });
});
