import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import Redis from "../../../../Server/Infrastructure/Redis";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import PendingInviteeProfiles from "../../../../Server/Utils/TeamMember/PendingInviteeProfiles";
import ObjectID from "../../../../Types/ObjectID";
import { DataSource, EntityManager } from "typeorm";

describe("PendingInviteeProfiles per-project cache", () => {
  const projectA: string = ObjectID.generate().toString().toLowerCase();
  const projectB: string = ObjectID.generate().toString().toLowerCase();
  const readerId: string = ObjectID.generate().toString().toLowerCase();
  const pendingUserId: string = ObjectID.generate().toString().toLowerCase();
  const acceptedUserId: string = ObjectID.generate().toString().toLowerCase();

  beforeEach(() => {
    PendingInviteeProfiles.clearCache();
    jest.restoreAllMocks();
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
  });

  afterEach(() => {
    PendingInviteeProfiles.clearCache();
    jest.restoreAllMocks();
  });

  it("caches an empty pending-invitee snapshot per project so repeated reads make zero Postgres queries", async () => {
    const queryMock: jest.Mock = jest.fn().mockResolvedValue([]);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({ query: queryMock } as unknown as DataSource);

    const first: unknown = await PendingInviteeProfiles.readPendingMemberships({
      userIds: [acceptedUserId],
      reader: { projectId: projectA },
    });
    const second: unknown = await PendingInviteeProfiles.readPendingMemberships(
      {
        userIds: [acceptedUserId, pendingUserId],
        reader: { projectId: projectA },
      },
    );

    expect(first).toEqual([]);
    expect(second).toEqual([]);
    expect(queryMock).toHaveBeenCalledTimes(1);
    expect(queryMock.mock.calls[0]![1]).toEqual([projectA]);
  });

  it("caches non-empty pending invitees per project and filters requested userIds in memory", async () => {
    const pendingRow: Record<string, unknown> = {
      userId: pendingUserId,
      projectId: projectA,
      inviteeName: "Grace Pending",
      inviteeEmail: "grace@example.test",
      createdAt: "2026-01-01T00:00:00.000Z",
    };

    const queryMock: jest.Mock = jest.fn().mockResolvedValue([pendingRow]);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({ query: queryMock } as unknown as DataSource);

    const hit: unknown = await PendingInviteeProfiles.readPendingMemberships({
      userIds: [pendingUserId, acceptedUserId],
      reader: { projectId: projectA },
    });
    const miss: unknown = await PendingInviteeProfiles.readPendingMemberships({
      userIds: [acceptedUserId],
      reader: { projectId: projectA },
    });

    expect(hit).toEqual([pendingRow]);
    expect(miss).toEqual([]);
    expect(queryMock).toHaveBeenCalledTimes(1);
  });

  it("uses L2 GlobalCache across cold L1 lookups and invalidates both L1 and L2 on membership change", async () => {
    const redisStore: Map<string, string> = new Map();
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(GlobalCache, "getString")
      .mockImplementation(
        async (namespace: string, key: string): Promise<string | null> => {
          return redisStore.get(`${namespace}-${key}`) || null;
        },
      );
    jest
      .spyOn(GlobalCache, "setString")
      .mockImplementation(
        async (
          namespace: string,
          key: string,
          value: string,
        ): Promise<void> => {
          redisStore.set(`${namespace}-${key}`, value);
        },
      );
    const deleteKeySpy: jest.SpyInstance = jest
      .spyOn(GlobalCache, "deleteKey")
      .mockImplementation(
        async (namespace: string, key: string): Promise<void> => {
          redisStore.delete(`${namespace}-${key}`);
        },
      );

    const queryMock: jest.Mock = jest.fn().mockResolvedValue([]);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({ query: queryMock } as unknown as DataSource);

    // Cold L1 + cold L2 -> populates both from Postgres.
    await PendingInviteeProfiles.readPendingMemberships({
      userIds: [acceptedUserId],
      reader: { projectId: projectA },
    });
    expect(queryMock).toHaveBeenCalledTimes(1);

    // Simulate a second pod with an empty L1 -> served from Redis L2 without hitting Postgres.
    PendingInviteeProfiles.clearCache();
    await PendingInviteeProfiles.readPendingMemberships({
      userIds: [acceptedUserId],
      reader: { projectId: projectA },
    });
    expect(queryMock).toHaveBeenCalledTimes(1);

    // Membership change invalidates both L1 and L2 -> next read queries Postgres again.
    await PendingInviteeProfiles.invalidateForMembershipChange({
      projectId: new ObjectID(projectA),
      userId: new ObjectID(pendingUserId),
    });
    expect(deleteKeySpy).toHaveBeenCalledWith(
      "pending-invitees-project",
      projectA,
    );

    await PendingInviteeProfiles.readPendingMemberships({
      userIds: [acceptedUserId],
      reader: { projectId: projectA },
    });
    expect(queryMock).toHaveBeenCalledTimes(2);
  });

  it("fast-paths human readers when none of their projects have pending invitees", async () => {
    const queryMock: jest.Mock = jest
      .fn()
      .mockImplementation(
        async (sql: string): Promise<Array<Record<string, unknown>>> => {
          if (sql.includes('SELECT DISTINCT "projectId"')) {
            return [{ projectId: projectA }, { projectId: projectB }];
          }
          return [];
        },
      );
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({ query: queryMock } as unknown as DataSource);

    const first: unknown = await PendingInviteeProfiles.readPendingMemberships({
      userIds: [acceptedUserId],
      reader: { userId: readerId },
    });
    expect(first).toEqual([]);
    // 1 query for readerProjectIds + 2 queries for project snapshots (A & B).
    expect(queryMock).toHaveBeenCalledTimes(3);

    // Subsequent reads for the same reader hit L1 with zero Postgres queries.
    const second: unknown = await PendingInviteeProfiles.readPendingMemberships(
      {
        userIds: [acceptedUserId, pendingUserId],
        reader: { userId: readerId },
      },
    );
    expect(second).toEqual([]);
    expect(queryMock).toHaveBeenCalledTimes(3);
  });

  it("for multi-project readers with pending invitees, skips DB for non-candidates and queries only candidates", async () => {
    const pendingRowA: Record<string, unknown> = {
      userId: pendingUserId,
      projectId: projectA,
      inviteeName: "Grace",
      inviteeEmail: "grace@example.test",
      createdAt: "2026-01-01T00:00:00.000Z",
    };

    const queryMock: jest.Mock = jest
      .fn()
      .mockImplementation(
        async (
          sql: string,
          params: Array<unknown>,
        ): Promise<Array<Record<string, unknown>>> => {
          if (sql.includes('SELECT DISTINCT "projectId"')) {
            return [{ projectId: projectA }, { projectId: projectB }];
          }
          if (sql.includes('WHERE "pending"."projectId" = $1::uuid')) {
            return params[0] === projectA ? [pendingRowA] : [];
          }
          // Multi-project candidate query: assume user accepted projectB, so not pending.
          return [];
        },
      );
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({ query: queryMock } as unknown as DataSource);

    // Non-candidate user -> 0 cross-project queries after warming project snapshots.
    const nonCandidateResult: unknown =
      await PendingInviteeProfiles.readPendingMemberships({
        userIds: [acceptedUserId],
        reader: { userId: readerId },
      });
    expect(nonCandidateResult).toEqual([]);
    expect(queryMock).toHaveBeenCalledTimes(3);

    // Candidate user -> falls back to exact cross-project SQL for only the candidate ID.
    const candidateResult: unknown =
      await PendingInviteeProfiles.readPendingMemberships({
        userIds: [acceptedUserId, pendingUserId],
        reader: { userId: readerId },
      });
    expect(candidateResult).toEqual([]);
    expect(queryMock).toHaveBeenCalledTimes(4);
    expect(queryMock.mock.calls[3]![1]).toEqual([[pendingUserId], readerId]);
  });

  it("bypasses cache when an EntityManager transaction is provided", async () => {
    const managerQueryMock: jest.Mock = jest.fn().mockResolvedValue([]);
    const dataSourceQueryMock: jest.Mock = jest.fn().mockResolvedValue([]);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({ query: dataSourceQueryMock } as unknown as DataSource);

    await PendingInviteeProfiles.readPendingMemberships({
      userIds: [pendingUserId],
      reader: { projectId: projectA },
      manager: { query: managerQueryMock } as unknown as EntityManager,
    });
    await PendingInviteeProfiles.readPendingMemberships({
      userIds: [pendingUserId],
      reader: { projectId: projectA },
      manager: { query: managerQueryMock } as unknown as EntityManager,
    });

    expect(managerQueryMock).toHaveBeenCalledTimes(2);
    expect(dataSourceQueryMock).not.toHaveBeenCalled();
  });

  it("clears L1 cache when TeamMemberService.forgetTeamIdsForUser runs", async () => {
    const queryMock: jest.Mock = jest.fn().mockResolvedValue([]);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({ query: queryMock } as unknown as DataSource);

    await PendingInviteeProfiles.readPendingMemberships({
      userIds: [acceptedUserId],
      reader: { projectId: projectA },
    });
    expect(queryMock).toHaveBeenCalledTimes(1);

    TeamMemberService.forgetTeamIdsForUser(
      new ObjectID(readerId),
      new ObjectID(projectA),
    );

    await PendingInviteeProfiles.readPendingMemberships({
      userIds: [acceptedUserId],
      reader: { projectId: projectA },
    });
    expect(queryMock).toHaveBeenCalledTimes(2);
  });
});
