import InstanceChangeEventService from "../../../../Server/Services/InstanceChangeEventService";
import Select from "../../../../Server/Types/Database/Select";
import { InstanceChangeEventToWrite } from "../../../../Server/Utils/InstanceHealth/InstanceChangeEventWrites";
import InstanceChangeRecorder, {
  getSettingsWritten,
  InstanceSettingsSave,
} from "../../../../Server/Utils/InstanceHealth/InstanceChangeRecorder";
import logger from "../../../../Server/Utils/Logger";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import { InstanceChangeKind } from "../../../../Types/InstallationHealth/InstanceChanges";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * RECORDING WHAT CHANGED ON THE SERVER (#12800).
 *
 * A process that starts says so, with its role, host and version, and the
 * first of a new version says the version changed - once, however many
 * start at once. A master admin's save of the server settings is kept as
 * the names of the settings it changed and who saved them: never a value,
 * and nothing for a save that changed nothing or that nobody made.
 */

const NOW: Date = new Date("2026-12-04T14:02:00.000Z");

let recordEvent: SpyInstance<typeof InstanceChangeEventService.recordEvent>;
let readLastVersion: SpyInstance<
  typeof InstanceChangeEventService.readLastVersion
>;
let warn: SpyInstance<typeof logger.warn>;

beforeEach(() => {
  recordEvent = jest
    .spyOn(InstanceChangeEventService, "recordEvent")
    .mockResolvedValue(true);
  readLastVersion = jest
    .spyOn(InstanceChangeEventService, "readLastVersion")
    .mockResolvedValue(null);
  warn = jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

// What was written, each change in order.
function written(): Array<InstanceChangeEventToWrite> {
  return recordEvent.mock.calls.map(
    (call: [InstanceChangeEventToWrite]): InstanceChangeEventToWrite => {
      return call[0];
    },
  );
}

describe("a process that starts", () => {
  test("the first ever: that it started, with its role, host and version, and no version change", async () => {
    await InstanceChangeRecorder.recordProcessStarted({
      role: "worker",
      appVersion: "18.2.0",
      hostname: "oneuptime-worker-7d9f",
      now: NOW,
    });

    expect(written()).toEqual([
      {
        kind: InstanceChangeKind.ProcessStarted,
        occurredAt: NOW,
        appVersion: "18.2.0",
        actorUserId: null,
        summary:
          "A worker process started on oneuptime-worker-7d9f, running 18.2.0.",
        metadata: { role: "worker", hostname: "oneuptime-worker-7d9f" },
        dedupeKey: null,
      },
    ]);
  });

  test("on the version recorded last: only that it started", async () => {
    readLastVersion.mockResolvedValue({ eventId: "e1", appVersion: "18.2.0" });

    await InstanceChangeRecorder.recordProcessStarted({
      role: "all",
      appVersion: "18.2.0",
      hostname: "app-1",
      now: NOW,
    });

    expect(
      written().map((event: InstanceChangeEventToWrite): string => {
        return event.kind;
      }),
    ).toEqual([InstanceChangeKind.ProcessStarted]);
  });

  test("on another version: the version change too, keyed by the change it follows so it is written once", async () => {
    readLastVersion.mockResolvedValue({ eventId: "e1", appVersion: "18.1.0" });

    await InstanceChangeRecorder.recordProcessStarted({
      role: "all",
      appVersion: "18.2.0",
      hostname: "app-1",
      now: NOW,
    });

    expect(written()[1]).toEqual({
      kind: InstanceChangeKind.VersionChanged,
      occurredAt: NOW,
      appVersion: "18.2.0",
      actorUserId: null,
      summary: "The version changed from 18.1.0 to 18.2.0.",
      metadata: { fromVersion: "18.1.0", role: "all", hostname: "app-1" },
      dedupeKey: "version-changed:e1:18.2.0",
    });
  });

  test("with no version named: that it started, and no version change", async () => {
    readLastVersion.mockResolvedValue({ eventId: "e1", appVersion: "18.1.0" });

    await InstanceChangeRecorder.recordProcessStarted({
      role: "all",
      appVersion: "unknown",
      hostname: "app-1",
      now: NOW,
    });

    expect(written()).toHaveLength(1);
    expect(written()[0]?.kind).toBe(InstanceChangeKind.ProcessStarted);
  });

  test("a database that cannot be written: said in the log, and the start goes on", async () => {
    readLastVersion.mockRejectedValue(new Error("connection refused"));

    await expect(
      InstanceChangeRecorder.recordProcessStarted({ role: "all", now: NOW }),
    ).resolves.toBeUndefined();

    expect(recordEvent).not.toHaveBeenCalled();
    expect(String(warn.mock.calls[0]?.[0])).toContain("connection refused");
  });
});

describe("the server settings a master admin saves", () => {
  const adminId: ObjectID = ObjectID.generate();
  const rowId: ObjectID = ObjectID.generate();

  function config(values: Record<string, unknown>): GlobalConfig {
    return Object.assign(new GlobalConfig(), values);
  }

  /*
   * A save as GlobalConfigService makes it: remembered once it may be
   * written, recorded once it is.
   */
  async function save(data: {
    save: InstanceSettingsSave;
    before: GlobalConfig | Error;
    after: GlobalConfig | Error;
    writtenRowIds?: Array<ObjectID> | undefined;
  }): Promise<{
    selects: Array<Select<GlobalConfig>>;
    readIds: Array<ObjectID>;
  }> {
    const selects: Array<Select<GlobalConfig>> = [];
    const readIds: Array<ObjectID> = [];

    await InstanceChangeRecorder.rememberSettingsBefore({
      save: data.save,
      read: async (select: Select<GlobalConfig>): Promise<GlobalConfig> => {
        selects.push(select);

        if (data.before instanceof Error) {
          throw data.before;
        }

        return data.before;
      },
    });

    await InstanceChangeRecorder.recordSettingsSaved({
      save: data.save,
      writtenRowIds: data.writtenRowIds ?? [rowId],
      read: async (
        id: ObjectID,
        select: Select<GlobalConfig>,
      ): Promise<GlobalConfig> => {
        readIds.push(id);
        selects.push(select);

        if (data.after instanceof Error) {
          throw data.after;
        }

        return data.after;
      },
      now: NOW,
    });

    return { selects, readIds };
  }

  test("names the settings it changed and who saved them, never their values", async () => {
    const reads: {
      selects: Array<Select<GlobalConfig>>;
      readIds: Array<ObjectID>;
    } = await save({
      save: {
        data: {
          smtpHost: "smtp.new.example",
          smtpPassword: "the-new-secret",
          smtpPort: 587,
        },
        props: { userId: adminId },
      },
      before: config({
        smtpHost: "smtp.old.example",
        smtpPassword: "the-old-secret",
        smtpPort: 587,
      }),
      after: config({
        smtpHost: "smtp.new.example",
        smtpPassword: "the-new-secret",
        smtpPort: 587,
      }),
    });

    // Read before and after, as stored, by the row written.
    expect(reads.selects).toEqual([
      { smtpHost: true, smtpPassword: true, smtpPort: true },
      { smtpHost: true, smtpPassword: true, smtpPort: true },
    ]);
    expect(reads.readIds).toEqual([rowId]);
    expect(written()).toEqual([
      {
        kind: InstanceChangeKind.SettingsChanged,
        occurredAt: NOW,
        appVersion: expect.any(String),
        actorUserId: adminId.toString(),
        summary: "Server settings saved: smtpHost, smtpPassword.",
        metadata: {
          fields: [
            { name: "smtpHost", title: "SMTP Host" },
            { name: "smtpPassword", title: "SMTP Password" },
          ],
        },
        dedupeKey: null,
      },
    ]);

    const kept: string = JSON.stringify(written());

    for (const value of [
      "the-new-secret",
      "the-old-secret",
      "smtp.new.example",
      "smtp.old.example",
    ]) {
      expect({ value, kept: kept.includes(value) }).toEqual({
        value,
        kept: false,
      });
    }
  });

  test("a save that changed nothing - a form sends every field it shows - is not kept", async () => {
    await save({
      save: {
        data: { smtpHost: "smtp.example", smtpPort: 587 },
        props: { userId: adminId },
      },
      before: config({ smtpHost: "smtp.example", smtpPort: 587 }),
      after: config({ smtpHost: "smtp.example", smtpPort: 587 }),
    });

    expect(recordEvent).not.toHaveBeenCalled();
  });

  test("through the master API key: the admin it acts as, and the key", async () => {
    await save({
      save: {
        data: { disableSignup: true },
        props: { userId: adminId, apiKeyName: "Master API Key" },
      },
      before: config({ disableSignup: false }),
      after: config({ disableSignup: true }),
    });

    expect(written()[0]).toMatchObject({
      actorUserId: adminId.toString(),
      metadata: {
        fields: [{ name: "disableSignup", title: "Disable Signup" }],
        credential: "Master API Key",
      },
    });
  });

  test("a write the server makes itself, with nobody behind it, is not kept nor read", async () => {
    const reads: {
      selects: Array<Select<GlobalConfig>>;
      readIds: Array<ObjectID>;
    } = await save({
      save: { data: { disableSignup: true }, props: {} },
      before: config({ disableSignup: false }),
      after: config({ disableSignup: true }),
    });

    expect(reads.selects).toEqual([]);
    expect(recordEvent).not.toHaveBeenCalled();
  });

  test("a save that wrote no row is not kept", async () => {
    await save({
      save: { data: { disableSignup: true }, props: { userId: adminId } },
      before: config({ disableSignup: false }),
      after: config({ disableSignup: true }),
      writtenRowIds: [],
    });

    expect(recordEvent).not.toHaveBeenCalled();
  });

  test("a read that fails, before or after: every setting the save wrote is named", async () => {
    await save({
      save: {
        data: { smtpHost: "smtp.example", smtpPort: 587 },
        props: { userId: adminId },
      },
      before: new Error("read failed"),
      after: config({ smtpHost: "smtp.example", smtpPort: 587 }),
    });
    await save({
      save: {
        data: { smtpHost: "smtp.example", smtpPort: 587 },
        props: { userId: adminId },
      },
      before: config({ smtpHost: "smtp.example", smtpPort: 587 }),
      after: new Error("read failed"),
    });

    expect(
      written().map((event: InstanceChangeEventToWrite): string => {
        return event.summary;
      }),
    ).toEqual([
      "Server settings saved: smtpHost, smtpPort.",
      "Server settings saved: smtpHost, smtpPort.",
    ]);
  });

  test("a record that cannot be written: said in the log, and the save goes on", async () => {
    recordEvent.mockRejectedValue(new Error("connection refused"));

    await expect(
      save({
        save: { data: { disableSignup: true }, props: { userId: adminId } },
        before: config({ disableSignup: false }),
        after: config({ disableSignup: true }),
      }),
    ).resolves.toBeDefined();

    expect(String(warn.mock.calls[0]?.[0])).toContain("connection refused");
  });

  test("every record's own columns, and what is no column, are no settings", () => {
    expect(
      getSettingsWritten({
        _id: "id",
        version: 3,
        updatedAt: new Date(),
        lastModifiedByUserId: adminId,
        smtpHost: "smtp.example",
        smtpPort: undefined,
        notAColumn: true,
      }),
    ).toEqual(["smtpHost"]);
    expect(getSettingsWritten(null)).toEqual([]);
  });
});
