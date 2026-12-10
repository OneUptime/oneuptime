import { jest } from "@jest/globals";
import CallLog from "Common/Models/DatabaseModels/CallLog";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import CallLogService from "Common/Server/Services/CallLogService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import ObjectID from "Common/Types/ObjectID";

/*
 * ONE SMS'S OR CALL'S LOG HELD IN MEMORY, as a provider's reports reach it
 * (ProviderReportWrite):
 *
 *   - findOneById and findOneBy read the log as it is now: every column it
 *     was given, as a model;
 *   - compareAndSetColumnsByIdWithoutHooks lands only while the log still
 *     holds every value the write expects - a column it has none of holds
 *     null - as Postgres does under the statement's WHERE, and says whether
 *     it landed.
 *
 * What landed is kept, in order (writes). A test can land another report's
 * write between a read and the write that follows it (landFirst): two
 * reports for one message at once, the other one first.
 *
 * standIn takes the place of the SMS logs' service or the call logs';
 * jest.restoreAllMocks puts it back.
 */

export interface MessageLogColumns {
  projectId?: ObjectID | undefined;
  status?: string | null | undefined;
  statusMessage?: string | null | undefined;
  errorCode?: string | null | undefined;
  statusCallbackToken?: string | undefined;
  userOnCallLogTimelineId?: ObjectID | undefined;
  providerMessageId?: string | undefined;
  createdAt?: Date | undefined;
}

export default class MessageLogRow {
  public readonly id: ObjectID;
  public readonly columns: MessageLogColumns;
  // Every write that landed, in order: this report's and the ones landed first.
  public readonly writes: Array<MessageLogColumns> = [];
  // Writes to land just before the next one is compared, in order.
  private readonly toLandFirst: Array<MessageLogColumns> = [];

  public constructor(columns: MessageLogColumns, id?: ObjectID | undefined) {
    this.id = id || ObjectID.generate();
    this.columns = { ...columns };
  }

  // Another report's write, landing after the next read and before its write.
  public landFirst(columns: MessageLogColumns): void {
    this.toLandFirst.push(columns);
  }

  public standIn(service: typeof SmsLogService | typeof CallLogService): void {
    const read: () => Promise<SmsLog | CallLog> = async (): Promise<
      SmsLog | CallLog
    > => {
      return this.readAs(
        service === CallLogService ? new CallLog() : new SmsLog(),
      );
    };

    jest.spyOn(service, "findOneById").mockImplementation(read as never);
    jest.spyOn(service, "findOneBy").mockImplementation(read as never);
    jest
      .spyOn(service, "compareAndSetColumnsByIdWithoutHooks")
      .mockImplementation((async (input: {
        id: ObjectID;
        data: MessageLogColumns;
        expectedData: MessageLogColumns;
      }): Promise<boolean> => {
        return this.compareAndSet(input);
      }) as never);
  }

  private readAs<T extends SmsLog | CallLog>(model: T): T {
    model.id = this.id;
    Object.assign(model, this.columns);

    return model;
  }

  private compareAndSet(input: {
    id: ObjectID;
    data: MessageLogColumns;
    expectedData: MessageLogColumns;
  }): boolean {
    for (const first of this.toLandFirst.splice(0)) {
      this.land(first);
    }

    if (input.id.toString() !== this.id.toString()) {
      return false;
    }

    for (const [column, expected] of Object.entries(input.expectedData)) {
      const held: unknown =
        (this.columns as Record<string, unknown>)[column] ?? null;

      if (held !== (expected ?? null)) {
        return false;
      }
    }

    this.land(input.data);

    return true;
  }

  private land(columns: MessageLogColumns): void {
    Object.assign(this.columns, columns);
    this.writes.push({ ...columns });
  }
}
