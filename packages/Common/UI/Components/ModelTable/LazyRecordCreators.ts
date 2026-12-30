/*
 * Type-only on purpose: the one place these are loaded is the import() below,
 * so they stay out of the first load of every page with a list.
 */
import type * as RecordCreatorsBundle from "./RecordCreatorsBundle";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { LazyLibrary } from "../../Utils/LazyLibrary";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";

type RecordCreatorsModule = typeof RecordCreatorsBundle;

/*
 * What a list reads to say who created its records, beyond a person's name
 * (#22020): the names of API keys and workflows (UseRecordActorNames), and the
 * people its "Created By" filter offers (RecordCreatorsAPI). They bring the
 * models of a workflow, an API key, on-call schedules and policies. Every list
 * can show its creators and few do, so all of it is a file of its own, loaded
 * with the first row that names a key or a workflow, or once the filter asks
 * for people.
 */
const recordCreators: LazyLibrary<RecordCreatorsModule> =
  new LazyLibrary<RecordCreatorsModule>(
    async (): Promise<RecordCreatorsModule> => {
      return await import("./RecordCreatorsBundle");
    },
  );

// Loads it, once however many ask; a failed load is retried by the next.
export const loadRecordCreators: () => Promise<RecordCreatorsModule> =
  (): Promise<RecordCreatorsModule> => {
    return recordCreators.load();
  };

// The one read the filter's picker makes of a ModelAPI, answered with people.
export const getRecordCreatorsAPI: (data: {
  modelType: { new (): BaseModel };
  // The API the list reads its records through.
  recordsAPI: typeof ModelAPI;
}) => typeof ModelAPI = (data: {
  modelType: { new (): BaseModel };
  recordsAPI: typeof ModelAPI;
}): typeof ModelAPI => {
  return {
    getList: async (
      options: Parameters<typeof ModelAPI.getList>[0],
    ): Promise<unknown> => {
      const { RecordCreatorsAPI }: RecordCreatorsModule =
        await loadRecordCreators();

      return new RecordCreatorsAPI(data).toModelAPI().getList(options);
    },
  } as unknown as typeof ModelAPI;
};
