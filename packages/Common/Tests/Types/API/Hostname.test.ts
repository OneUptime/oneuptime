import Hostname from "../../../Types/API/Hostname";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject, ObjectType } from "../../../Types/JSON";

describe("Hostname", () => {
  test("new Hostname(hostname) should throw an error if invalid hostname is given", () => {
    expect(() => {
      return new Hostname("undefined undefined");
    }).toThrowError(BadDataException);
    expect(() => {
      return new Hostname("localhost 5000");
    }).toThrow(BadDataException);
    expect(() => {
      new Hostname("localhost:5000").hostname = "localhost 6000";
    }).toThrow(BadDataException);
  });
  test("new Hostname(hostname) should return a valid object", () => {
    const hostnameObject: Hostname = new Hostname("localhost:5000");
    expect(hostnameObject.hostname).toBeTruthy();
    expect(hostnameObject.hostname).toBe("localhost:5000");
    expect(hostnameObject.toString()).toBe("localhost:5000");
  });

  /*
   * An answer that holds a host that is none is still read, so that the
   * monitor it is of can be opened and corrected (#18166).
   */
  test.each(["my server", "https://example.com/", " "])(
    "fromJSON keeps %p, which is none, as it is written",
    (value: string) => {
      const json: JSONObject = { _type: ObjectType.Hostname, value: value };
      const hostname: Hostname = Hostname.fromJSON(json);

      expect(hostname.toString()).toBe(value);
      expect(hostname.toJSON()).toEqual(json);
      expect(() => {
        return new Hostname(value);
      }).toThrow("is not in valid format.");
    },
  );

  test("fromJSON refuses what is of another type", () => {
    expect(() => {
      return Hostname.fromJSON({ _type: ObjectType.IP, value: "10.0.0.7" });
    }).toThrow("Invalid JSON");
  });
});
