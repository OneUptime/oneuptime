import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import Redis from "../../../Server/Infrastructure/Redis";
import ProjectService from "../../../Server/Services/ProjectService";
import UserService from "../../../Server/Services/UserService";
import logger from "../../../Server/Utils/Logger";
import ObjectID from "../../../Types/ObjectID";

describe("ProjectService & UserService Redis-throttled hook-free updateLastActive", () => {
  beforeEach(() => {
    ProjectService.clearLastActiveCache();
    UserService.clearLastActiveCache();
    jest.restoreAllMocks();
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined as never;
    });
  });

  afterEach(() => {
    ProjectService.clearLastActiveCache();
    UserService.clearLastActiveCache();
    jest.restoreAllMocks();
  });

  describe("ProjectService.updateLastActive", () => {
    it("uses updateColumnsByIdWithoutHooks with skipUpdateDateColumn and 5-minute Redis NX throttle", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const lowerId: string = projectId.toString().toLowerCase();

      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      const setNxSpy: jest.SpyInstance = jest
        .spyOn(GlobalCache, "setStringIfNotExists")
        .mockResolvedValue(true);
      const hookFreeSpy: jest.SpyInstance = jest
        .spyOn(ProjectService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined);
      const updateOneSpy: jest.SpyInstance = jest.spyOn(
        ProjectService,
        "updateOneById",
      );

      await ProjectService.updateLastActive(projectId);
      // Second call on the same pod hits local memo without touching Redis or Postgres.
      await ProjectService.updateLastActive(projectId);

      expect(setNxSpy).toHaveBeenCalledTimes(1);
      expect(setNxSpy).toHaveBeenCalledWith(
        "project-last-active",
        lowerId,
        "1",
        { expiresInSeconds: 300 },
      );
      expect(hookFreeSpy).toHaveBeenCalledTimes(1);
      expect(hookFreeSpy).toHaveBeenCalledWith({
        id: projectId,
        data: {
          lastActive: expect.any(Date),
        },
        skipUpdateDateColumn: true,
      });
      expect(updateOneSpy).not.toHaveBeenCalled();
    });

    it("skips Postgres write when another pod already holds the Redis throttle key", async () => {
      const projectId: ObjectID = ObjectID.generate();

      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      const setNxSpy: jest.SpyInstance = jest
        .spyOn(GlobalCache, "setStringIfNotExists")
        .mockResolvedValue(false);
      const hookFreeSpy: jest.SpyInstance = jest
        .spyOn(ProjectService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined);

      await ProjectService.updateLastActive(projectId);
      await ProjectService.updateLastActive(projectId);

      expect(setNxSpy).toHaveBeenCalledTimes(1);
      expect(hookFreeSpy).not.toHaveBeenCalled();
    });

    it("clears local and Redis throttle entries if the Postgres write fails so retry succeeds", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const lowerId: string = projectId.toString().toLowerCase();

      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      const setNxSpy: jest.SpyInstance = jest
        .spyOn(GlobalCache, "setStringIfNotExists")
        .mockResolvedValue(true);
      const deleteKeySpy: jest.SpyInstance = jest
        .spyOn(GlobalCache, "deleteKey")
        .mockResolvedValue(undefined);
      const hookFreeSpy: jest.SpyInstance = jest
        .spyOn(ProjectService, "updateColumnsByIdWithoutHooks")
        .mockRejectedValueOnce(new Error("transient db error"))
        .mockResolvedValueOnce(undefined);

      await ProjectService.updateLastActive(projectId);
      expect(deleteKeySpy).toHaveBeenCalledWith("project-last-active", lowerId);

      await ProjectService.updateLastActive(projectId);
      expect(setNxSpy).toHaveBeenCalledTimes(2);
      expect(hookFreeSpy).toHaveBeenCalledTimes(2);
    });

    it("falls back to local throttle and hook-free write when Redis is disconnected", async () => {
      const projectId: ObjectID = ObjectID.generate();

      jest.spyOn(Redis, "isConnected").mockReturnValue(false);
      const setNxSpy: jest.SpyInstance = jest.spyOn(
        GlobalCache,
        "setStringIfNotExists",
      );
      const hookFreeSpy: jest.SpyInstance = jest
        .spyOn(ProjectService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined);

      await ProjectService.updateLastActive(projectId);
      await ProjectService.updateLastActive(projectId);

      expect(setNxSpy).not.toHaveBeenCalled();
      expect(hookFreeSpy).toHaveBeenCalledTimes(1);
    });
  });

  describe("UserService.updateLastActive", () => {
    it("uses updateColumnsByIdWithoutHooks with skipUpdateDateColumn and 5-minute Redis NX throttle", async () => {
      const userId: ObjectID = ObjectID.generate();
      const lowerId: string = userId.toString().toLowerCase();

      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      const setNxSpy: jest.SpyInstance = jest
        .spyOn(GlobalCache, "setStringIfNotExists")
        .mockResolvedValue(true);
      const hookFreeSpy: jest.SpyInstance = jest
        .spyOn(UserService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined);
      const updateOneSpy: jest.SpyInstance = jest.spyOn(
        UserService,
        "updateOneById",
      );

      await UserService.updateLastActive(userId);
      await UserService.updateLastActive(userId);

      expect(setNxSpy).toHaveBeenCalledTimes(1);
      expect(setNxSpy).toHaveBeenCalledWith("user-last-active", lowerId, "1", {
        expiresInSeconds: 300,
      });
      expect(hookFreeSpy).toHaveBeenCalledTimes(1);
      expect(hookFreeSpy).toHaveBeenCalledWith({
        id: userId,
        data: {
          lastActive: expect.any(Date),
        },
        skipUpdateDateColumn: true,
      });
      expect(updateOneSpy).not.toHaveBeenCalled();
    });

    it("skips Postgres write when another pod already holds the Redis throttle key", async () => {
      const userId: ObjectID = ObjectID.generate();

      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      const setNxSpy: jest.SpyInstance = jest
        .spyOn(GlobalCache, "setStringIfNotExists")
        .mockResolvedValue(false);
      const hookFreeSpy: jest.SpyInstance = jest
        .spyOn(UserService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined);

      await UserService.updateLastActive(userId);
      await UserService.updateLastActive(userId);

      expect(setNxSpy).toHaveBeenCalledTimes(1);
      expect(hookFreeSpy).not.toHaveBeenCalled();
    });

    it("clears local and Redis throttle entries if the Postgres write fails", async () => {
      const userId: ObjectID = ObjectID.generate();
      const lowerId: string = userId.toString().toLowerCase();

      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest.spyOn(GlobalCache, "setStringIfNotExists").mockResolvedValue(true);
      const deleteKeySpy: jest.SpyInstance = jest
        .spyOn(GlobalCache, "deleteKey")
        .mockResolvedValue(undefined);
      const hookFreeSpy: jest.SpyInstance = jest
        .spyOn(UserService, "updateColumnsByIdWithoutHooks")
        .mockRejectedValueOnce(new Error("transient db error"))
        .mockResolvedValueOnce(undefined);

      await UserService.updateLastActive(userId);
      expect(deleteKeySpy).toHaveBeenCalledWith("user-last-active", lowerId);

      await UserService.updateLastActive(userId);
      expect(hookFreeSpy).toHaveBeenCalledTimes(2);
    });
  });
});
