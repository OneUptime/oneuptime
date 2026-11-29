import DeleteOneBy from "./DeleteOneBy";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import PositiveNumber from "../../../Types/PositiveNumber";

interface DeleteBy<TBaseModel extends BaseModel>
  extends DeleteOneBy<TBaseModel> {
  limit: PositiveNumber | number;
  skip: PositiveNumber | number;
  /*
   * When true, bulk delete lookups omit the default ORDER BY "createdAt" DESC,
   * "_id" ASC so Postgres can stop as soon as it finds `limit` rows instead of
   * scanning and sorting the whole matching set (#11747).
   */
  unordered?: boolean | undefined;
}

export default DeleteBy;
