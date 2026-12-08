import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/InstanceCapacitySample";

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * A sample of 0 is a reading - an empty queue, no late monitors, no
   * connections in use - not a value left out. It was refused as "value is
   * required", and the hour's other samples with it, as they are written
   * together (RequiredColumnZeroValues, Common Tests).
   */
  protected override isRequiredColumnValueGiven(
    column: string,
    value: unknown,
  ): boolean {
    if (
      column === "value" &&
      typeof value === "number" &&
      Number.isFinite(value) &&
      value >= 0
    ) {
      return true;
    }

    return super.isRequiredColumnValueGiven(column, value);
  }
}

export default new Service();
