import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ObjectID from "../../../../Types/ObjectID";
import logger from "../../../../Server/Utils/Logger";
import SpanDiscovery from "../../../../Server/Utils/DataObservability/SpanDiscovery";
import TableUsageDiscovery from "../../../../Server/Utils/DataObservability/TableUsageDiscovery";
import TraceJobDiscovery from "../../../../Server/Utils/DataObservability/TraceJobDiscovery";

/*
 * One job a quarter hour reads what a project's spans say about its data:
 * the table usage, then the jobs that ran. A read of the table usage that
 * ran out of time failed the job before the jobs were looked at, so a big
 * project's jobs were never found (#12348).
 */
describe("SpanDiscovery.discoverProject", () => {
  const projectId: ObjectID = ObjectID.generate();
  let order: Array<string>;

  beforeEach(() => {
    order = [];
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
    jest
      .spyOn(TraceJobDiscovery, "discoverProject")
      .mockImplementation((async (data: { projectId: ObjectID }) => {
        order.push(`jobs ${data.projectId.toString()}`);

        return 0;
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("reads the table usage, then the jobs", async () => {
    jest
      .spyOn(TableUsageDiscovery, "discoverProject")
      .mockImplementation((async (data: { projectId: ObjectID }) => {
        order.push(`usage ${data.projectId.toString()}`);

        return 0;
      }) as never);

    await SpanDiscovery.discoverProject(projectId);

    expect(order).toEqual([
      `usage ${projectId.toString()}`,
      `jobs ${projectId.toString()}`,
    ]);
  });

  test("the jobs are read when the table usage cannot be, and the job still fails with its error", async () => {
    const timedOut: Error = new Error("Timeout exceeded: elapsed 45 seconds");

    jest
      .spyOn(TableUsageDiscovery, "discoverProject")
      .mockRejectedValue(timedOut as never);

    await expect(SpanDiscovery.discoverProject(projectId)).rejects.toBe(
      timedOut,
    );
    expect(order).toEqual([`jobs ${projectId.toString()}`]);
    expect(logger.error).toHaveBeenCalledWith(timedOut);
  });

  test("a failure to read the jobs fails the job", async () => {
    const failed: Error = new Error("ClickHouse is down");

    jest
      .spyOn(TableUsageDiscovery, "discoverProject")
      .mockResolvedValue(0 as never);
    jest
      .spyOn(TraceJobDiscovery, "discoverProject")
      .mockRejectedValue(failed as never);

    await expect(SpanDiscovery.discoverProject(projectId)).rejects.toBe(failed);
  });
});
