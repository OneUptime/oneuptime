import GroupBy from "./GroupBy";
import Query from "./Query";
import Select from "./Select";
import Sort from "./Sort";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";

export default interface FindOneBy<TBaseModel extends BaseModel> {
  query: Query<TBaseModel>;
  select?: Select<TBaseModel> | undefined;
  sort?: Sort<TBaseModel> | undefined;
  groupBy?: GroupBy<TBaseModel> | undefined;
  props: DatabaseCommonInteractionProps;
  /*
   * Opt-in read-replica routing (#11747): when true and a read replica is
   * configured via DATABASE_READ_REPLICA_HOST, runs the SELECT on a standby
   * connection; falls back transparently to the primary otherwise.
   */
  useReadReplica?: boolean | undefined;
}
