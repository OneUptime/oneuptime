import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject, ObjectType } from "../../Types/JSON";
import Port from "../../Types/Port";
import PositiveNumber from "../../Types/PositiveNumber";

describe("Testing class port", () => {
  test("should return a posetive number", () => {
    const value: Port = new Port(3000);
    expect(value.port.positiveNumber).toBeGreaterThanOrEqual(0);
    expect(new Port("6000").port.positiveNumber).toEqual(6000);
  });

  test('should throw exception "Port is not in valid format."', () => {
    expect(() => {
      new Port(67000);
    }).toThrow("Port is not in valid format.");
  });

  test("Port.port should be mutatable", () => {
    const value: Port = new Port(5000);
    value.port = new PositiveNumber(7000);
    expect(value.port.positiveNumber).toEqual(7000);
    expect(value.port.toNumber()).toEqual(7000);
  });

  test("try to mutating Port.port with invalid value should throw an BadDataException", () => {
    const value: Port = new Port(3000);
    expect(() => {
      value.port = new PositiveNumber("hj567");
    }).toThrowError(BadDataException);
    expect(() => {
      value.port = new PositiveNumber(-6000);
    }).toThrow(BadDataException);
  });

  test("If the supplied port is string type, is should convert it to number before creating port", () => {
    const value: Port = new Port("6000");
    expect(typeof value.port.positiveNumber).toBe("number");
  });

  /*
   * An answer that holds a port that is none is still read, so that the
   * monitor it is of can be opened and corrected (#18166).
   */
  describe("fromJSON", () => {
    test.each([70000, "70000", -1, "ssh", ""])(
      "keeps %p, which is none, as it is written",
      (value: string | number) => {
        const json: JSONObject = { _type: ObjectType.Port, value: value };
        const port: Port = Port.fromJSON(json);

        expect(port.toString()).toBe(value.toString());
        expect(port.toNumber()).toBeNaN();
        expect(port.toJSON()).toEqual(json);

        port.port = new PositiveNumber(443);
        expect(port.toJSON()).toEqual({ _type: ObjectType.Port, value: 443 });
        expect(port.toString()).toBe("443");
      },
    );

    test.each([443, "443"])(
      "reads the bare %p as the port it is",
      (value: string | number) => {
        const port: Port = Port.fromJSON(value as unknown as JSONObject);

        expect(port.toJSON()).toEqual({ _type: ObjectType.Port, value: 443 });
      },
    );

    test("refuses what is of another type", () => {
      expect(() => {
        return Port.fromJSON({ _type: ObjectType.IP, value: "10.0.0.7" });
      }).toThrow("Invalid JSON");
    });
  });

  /*
   * A port column is declared `TableColumnType.Number`, so whatever reaches
   * the transformer may be a Port, a string, or a plain number depending on
   * how far the request body got through deserialization. A raw number used
   * to fall off the end of `toDatabase` and return null, which wrote NULL
   * over an SMTP port the user had just typed — silently, since null is a
   * legal value for the column.
   */
  describe("toDatabase", () => {
    test("stores a Port instance as its number", () => {
      expect(Port.toDatabase(new Port(587))).toBe(587);
    });

    test("stores a raw string port as a number", () => {
      expect(Port.toDatabase("587" as unknown as Port)).toBe(587);
    });

    test("stores a raw number port rather than dropping it", () => {
      expect(Port.toDatabase(587 as unknown as Port)).toBe(587);
      expect(Port.toDatabase(0 as unknown as Port)).toBe(0);
      expect(Port.toDatabase(65535 as unknown as Port)).toBe(65535);
    });

    test("returns null for null", () => {
      expect(Port.toDatabase(null as unknown as Port)).toBeNull();
    });

    test("rejects a port outside the valid range instead of storing null", () => {
      expect(() => {
        return Port.toDatabase(70000 as unknown as Port);
      }).toThrow(BadDataException);
    });
  });
});
