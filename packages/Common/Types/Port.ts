import DatabaseProperty from "./Database/DatabaseProperty";
import BadDataException from "./Exception/BadDataException";
import { JSONObject, ObjectType } from "./JSON";
import PositiveNumber from "./PositiveNumber";
import Typeof from "./Typeof";

export default class Port extends DatabaseProperty {
  private _port: PositiveNumber = new PositiveNumber(0);

  // What fromJSON was given for a port, when it is none.
  private _notAPort: string | number | undefined = undefined;

  public get port(): PositiveNumber {
    return this._port;
  }
  public set port(value: PositiveNumber) {
    if (Port.isValid(value)) {
      this._port = value;
      this._notAPort = undefined;
    } else {
      throw new BadDataException("Port is not in valid format.");
    }
  }

  public override toJSON(): JSONObject {
    return {
      _type: ObjectType.Port,
      value: this._notAPort ?? (this as Port).toNumber(),
    };
  }

  /*
   * Lenient for the reason URL.fromJSON is: this is how a port crosses the
   * wire into the browser. One that is none is shown as it was written, and
   * its number is NaN, so that a monitor saved with it can still be opened, and
   * corrected. One saved as a bare number or text is read as well.
   */
  public static override fromJSON(json: JSONObject): Port {
    const written: unknown = json;
    const isBare: boolean =
      typeof written === Typeof.Number || typeof written === Typeof.String;

    if (!isBare && json["_type"] !== ObjectType.Port) {
      throw new BadDataException("Invalid JSON: " + JSON.stringify(json));
    }

    const value: string | number = ((isBare ? written : json["value"]) ??
      "") as string | number;

    try {
      return new Port(value);
    } catch {
      const port: Port = new Port(0);
      port._port = new PositiveNumber(NaN);
      port._notAPort = value;
      return port;
    }
  }

  public static isValid(port: number | string | PositiveNumber): boolean {
    if (typeof port === Typeof.String) {
      try {
        port = Number.parseInt(port.toString().trim(), 10);
      } catch {
        return false;
      }
    }

    if (port instanceof PositiveNumber) {
      port = port.toNumber();
    }

    if ((port as number) >= 0 && (port as number) <= 65535) {
      return true;
    }
    return false;
  }

  public constructor(port: number | string) {
    super();
    this.port = new PositiveNumber(port);
  }

  /*
   * A port column is declared `TableColumnType.Number`, so a raw number is
   * as legitimate an incoming value as a raw string — the SMTP forms send
   * one or the other depending on how far the value got through
   * deserialization. Dropping a number on the floor here wrote NULL over a
   * port the user had just typed, with no error anywhere.
   */
  public static override toDatabase(value: Port): number | null {
    /*
     * The declared parameter type stays Port-shaped so this still overrides
     * DatabaseProperty.toDatabase, but a raw string or number genuinely
     * arrives here — see the note above — so widen at the check instead.
     */
    const rawValue: unknown = value;

    if (typeof rawValue === "string" || typeof rawValue === "number") {
      value = new Port(rawValue);
    }

    if (value instanceof Port) {
      return value.toNumber();
    }

    return null;
  }

  public static override fromDatabase(_value: string | number): Port | null {
    if (_value) {
      return new Port(_value);
    }

    return null;
  }

  public override toString(): string {
    return (this._notAPort ?? this.port).toString();
  }

  public toNumber(): number {
    return this.port.toNumber();
  }
}
