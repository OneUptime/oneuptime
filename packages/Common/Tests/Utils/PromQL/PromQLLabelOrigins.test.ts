import {
  PromQLLabelsWithOrigins,
  attributesToPromQLLabels,
  attributesToPromQLLabelsWithOrigins,
} from "../../../Utils/PromQL/PromQLMetricNames";
import PromQLLabelOrigins, {
  PROMQL_METRIC_ONLY_LABELS,
} from "../../../Utils/PromQL/PromQLLabelOrigins";
import { SeriesLabelAttributes } from "../../../Types/Monitor/MetricMonitor/MetricSeriesResult";
import { JSONObject } from "../../../Types/JSON";
import { INHERITED_PROPERTY_NAMES } from "../../Helpers/InheritedNames";
import { describe, expect, test } from "@jest/globals";

/*
 * A PROMQL SERIES' LABELS, READ BACK TO THE ATTRIBUTES THEY CAME FROM
 * (#10559).
 *
 * PromQL names a series' labels by its attributes' keys with every dot an
 * underscore, and makes `job` and `instance` from the resource's service.
 * A PromQL monitor's incident links to the logs and the spans of the
 * series that breached, which carry the attributes, not the labels. The
 * labels are read back by what made each one in the rows the check read,
 * never guessed from the name: `resource_host_name` may be
 * `resource.host.name`, `resource.host_name` or a key with underscores.
 */

// A row's labels with their origins, recorded.
function recorded(
  ...rows: Array<Record<string, unknown>>
): PromQLLabelOrigins {
  const origins: PromQLLabelOrigins = new PromQLLabelOrigins();

  for (const row of rows) {
    origins.record(attributesToPromQLLabelsWithOrigins(row));
  }

  return origins;
}

const SPOOLER_ON_WEB_01: Record<string, unknown> = {
  name: "Spooler",
  startup_mode: "auto",
  "resource.host.name": "web-01",
  "resource.os.type": "windows",
};

describe("a series' labels and the attributes each came from", () => {
  test.each([
    ["a host's Windows service", SPOOLER_ON_WEB_01],
    [
      "a service's request durations",
      {
        "http.route": "/api/orders",
        "http.request.method": "GET",
        "http.response.status_code": 500,
        "resource.service.name": "checkout",
        "resource.service.namespace": "shop",
        "resource.service.instance.id": "checkout-7f9c",
      },
    ],
    ["two keys that name one label", { "a.b": "x", a_b: "y", "a-b": "z" }],
    [
      "values that are not text, and values that are empty",
      { count: 3, flag: true, blank: "", none: null, absent: undefined },
    ],
    [
      "a scope's raw attributes, and a metric's own le and quantile",
      {
        "scope.attributes": "{}",
        "scope.droppedAttributesCount": 0,
        le: "0.5",
        quantile: "0.99",
        __name__: "x",
        "http.route": "/",
      },
    ],
    ["a literal job and instance", { job: "node", instance: "10.0.0.7:9100" }],
  ])(
    "%s: the same labels as PromQL gives the series",
    (_name: string, attributes: Record<string, unknown>) => {
      expect(attributesToPromQLLabelsWithOrigins(attributes).labels).toEqual(
        attributesToPromQLLabels(attributes),
      );
    },
  );

  test("each label is the one attribute it was made from, by its stored key", () => {
    expect(
      attributesToPromQLLabelsWithOrigins(SPOOLER_ON_WEB_01).origins,
    ).toEqual({
      name: [{ key: "name", value: "Spooler" }],
      startup_mode: [{ key: "startup_mode", value: "auto" }],
      resource_host_name: [{ key: "resource.host.name", value: "web-01" }],
      resource_os_type: [{ key: "resource.os.type", value: "windows" }],
    });
  });

  test("a label two keys joined is both, in the order their values were joined", () => {
    const row: PromQLLabelsWithOrigins = attributesToPromQLLabelsWithOrigins({
      a_b: "y",
      "a.b": "x",
      "a-b": "z",
    });

    // Keys in order: "a-b" < "a.b" < "a_b".
    expect(row.labels).toEqual({ a_b: "z;x;y" });
    expect(row.origins).toEqual({
      a_b: [
        { key: "a-b", value: "z" },
        { key: "a.b", value: "x" },
        { key: "a_b", value: "y" },
      ],
    });
  });

  test("job and instance are the resource's service, its namespace before its name", () => {
    expect(
      attributesToPromQLLabelsWithOrigins({
        "resource.service.name": "checkout",
        "resource.service.namespace": "shop",
        "resource.service.instance.id": "checkout-7f9c",
      }).origins,
    ).toMatchObject({
      job: [
        { key: "resource.service.namespace", value: "shop" },
        { key: "resource.service.name", value: "checkout" },
      ],
      instance: [
        { key: "resource.service.instance.id", value: "checkout-7f9c" },
      ],
    });

    expect(
      attributesToPromQLLabelsWithOrigins({
        "resource.service.name": "checkout",
      }).origins["job"],
    ).toEqual([{ key: "resource.service.name", value: "checkout" }]);
  });

  test("an attribute named job or instance is the label, not the resource's service", () => {
    const row: PromQLLabelsWithOrigins = attributesToPromQLLabelsWithOrigins({
      job: "node",
      instance: "10.0.0.7:9100",
      "resource.service.name": "checkout",
      "resource.service.instance.id": "checkout-7f9c",
    });

    expect(row.labels["job"]).toBe("node");
    expect(row.origins["job"]).toEqual([{ key: "job", value: "node" }]);
    expect(row.origins["instance"]).toEqual([
      { key: "instance", value: "10.0.0.7:9100" },
    ]);
  });

  test("a value that is not text is its text; an empty one makes no label and no origin", () => {
    const row: PromQLLabelsWithOrigins = attributesToPromQLLabelsWithOrigins({
      "http.response.status_code": 500,
      blank: "",
      none: null,
    });

    expect(row.origins).toEqual({
      http_response_status_code: [
        { key: "http.response.status_code", value: "500" },
      ],
    });
  });

  test("le, quantile, the metric's name and a scope's raw attributes are no attribute's label", () => {
    const row: PromQLLabelsWithOrigins = attributesToPromQLLabelsWithOrigins({
      le: "0.5",
      quantile: "0.99",
      __name__: "x",
      "scope.attributes": "{}",
      "scope.dropped_attributes_count": 0,
    });

    expect(row.labels).toEqual({});
    expect(row.origins).toEqual({});
  });

  test.each(INHERITED_PROPERTY_NAMES)(
    "an attribute named %s is a label with an origin of its own",
    (name: string) => {
      const row: PromQLLabelsWithOrigins =
        attributesToPromQLLabelsWithOrigins({ [name]: "v" });

      expect(Object.keys(row.origins)).toEqual([name]);
      expect(Object.prototype.hasOwnProperty.call(row.origins, name)).toBe(
        true,
      );
      expect(row.origins[name]).toEqual([{ key: name, value: "v" }]);
    },
  );
});

describe("a series read back to its attributes", () => {
  test("a Windows service's series on its host: every label is the attribute it came from", () => {
    const attributes: SeriesLabelAttributes = recorded(
      SPOOLER_ON_WEB_01,
    ).attributesOf({
      name: "Spooler",
      resource_host_name: "web-01",
      resource_os_type: "windows",
      startup_mode: "auto",
    });

    expect(attributes).toEqual({
      attributes: {
        name: "Spooler",
        "resource.host.name": "web-01",
        "resource.os.type": "windows",
        startup_mode: "auto",
      },
      notCarried: [],
    });
  });

  test("job and instance are the service and its instance", () => {
    expect(
      recorded({
        "resource.service.name": "checkout",
        "resource.service.namespace": "shop",
        "resource.service.instance.id": "checkout-7f9c",
      }).attributesOf({ job: "shop/checkout", instance: "checkout-7f9c" }),
    ).toEqual({
      attributes: {
        "resource.service.instance.id": "checkout-7f9c",
        "resource.service.namespace": "shop",
        "resource.service.name": "checkout",
      },
      notCarried: [],
    });
  });

  test("a dotted key and an underscored one: each series is read back to its own", () => {
    // An SDK's metric, and the same metric sent by Prometheus remote write.
    const origins: PromQLLabelOrigins = recorded(
      { "tenant.id": "t-1", "resource.service.name": "orders" },
      { tenant_id: "t-2", job: "orders-legacy" },
    );

    expect(
      origins.attributesOf({ tenant_id: "t-1", job: "orders" }).attributes,
    ).toEqual({ "tenant.id": "t-1", "resource.service.name": "orders" });
    expect(
      origins.attributesOf({ tenant_id: "t-2", job: "orders-legacy" })
        .attributes,
    ).toEqual({ tenant_id: "t-2", job: "orders-legacy" });
  });

  test("one value two different keys made is no one key's: the label is left out", () => {
    const origins: PromQLLabelOrigins = recorded(
      { "tenant.id": "t-3", "resource.host.name": "web-01" },
      { tenant_id: "t-3", "resource.host.name": "web-01" },
    );

    expect(
      origins.attributesOf({ tenant_id: "t-3", resource_host_name: "web-01" }),
    ).toEqual({
      attributes: { "resource.host.name": "web-01" },
      notCarried: ["tenant_id"],
    });

    // And stays so, whatever is read after.
    origins.record(
      attributesToPromQLLabelsWithOrigins({ "tenant.id": "t-3" }),
    );
    expect(origins.originOf("tenant_id", "t-3")).toBeNull();
  });

  test("the same origin read again is the same origin", () => {
    const origins: PromQLLabelOrigins = recorded(
      SPOOLER_ON_WEB_01,
      SPOOLER_ON_WEB_01,
      { ...SPOOLER_ON_WEB_01 },
    );

    expect(origins.originOf("name", "Spooler")).toEqual([
      { key: "name", value: "Spooler" },
    ]);
  });

  test("a label two keys of one row joined is both of them", () => {
    expect(
      recorded({ "a.b": "x", a_b: "y" }).attributesOf({ a_b: "x;y" }),
    ).toEqual({ attributes: { "a.b": "x", a_b: "y" }, notCarried: [] });
  });

  test("a label the expression made, or a value no row had, is left out", () => {
    const origins: PromQLLabelOrigins = recorded(SPOOLER_ON_WEB_01);

    expect(
      origins.attributesOf({
        // label_replace(..., "team", "payments", "", "")
        team: "payments",
        // A value no row was read with.
        name: "W32Time",
        resource_host_name: "web-01",
      }),
    ).toEqual({
      attributes: { "resource.host.name": "web-01" },
      notCarried: ["name", "team"],
    });
  });

  test.each(Array.from(PROMQL_METRIC_ONLY_LABELS))(
    "%s is only a metric's, and left out",
    (label: string) => {
      expect(
        recorded(SPOOLER_ON_WEB_01).attributesOf({
          [label]: "0.5",
          resource_host_name: "web-01",
        }),
      ).toEqual({
        attributes: { "resource.host.name": "web-01" },
        notCarried: [label],
      });
    },
  );

  test("two labels that say different values for one attribute leave it out, and both labels", () => {
    // `x * on (instance) group_left (job) y`, its sides from two services.
    const origins: PromQLLabelOrigins = recorded(
      { "resource.service.name": "checkout", "resource.host.name": "web-01" },
      { "resource.service.name": "billing" },
    );

    expect(
      origins.attributesOf({
        job: "billing",
        resource_service_name: "checkout",
        resource_host_name: "web-01",
      }),
    ).toEqual({
      attributes: { "resource.host.name": "web-01" },
      notCarried: ["job", "resource_service_name"],
    });
  });

  test("two labels that say the same value for one attribute are one filter", () => {
    expect(
      recorded({ "resource.service.name": "checkout" }).attributesOf({
        job: "checkout",
        resource_service_name: "checkout",
      }),
    ).toEqual({
      attributes: { "resource.service.name": "checkout" },
      notCarried: [],
    });
  });

  test("an empty label is an absent one: neither carried nor left out", () => {
    expect(
      recorded(SPOOLER_ON_WEB_01).attributesOf({
        name: "",
        resource_host_name: "web-01",
      }),
    ).toEqual({
      attributes: { "resource.host.name": "web-01" },
      notCarried: [],
    });
  });

  test("a series with no labels has nothing to read back", () => {
    expect(recorded(SPOOLER_ON_WEB_01).attributesOf({})).toEqual({
      attributes: {},
      notCarried: [],
    });
  });

  test("nothing recorded: every label is left out, in name order", () => {
    expect(
      new PromQLLabelOrigins().attributesOf({
        resource_host_name: "web-01",
        name: "Spooler",
        job: "x",
      }),
    ).toEqual({
      attributes: {},
      notCarried: ["job", "name", "resource_host_name"],
    });
  });

  test("a label that is not text is read by its text", () => {
    expect(
      recorded({ "http.response.status_code": 500 }).attributesOf({
        http_response_status_code: 500,
      } as unknown as JSONObject),
    ).toEqual({
      attributes: { "http.response.status_code": "500" },
      notCarried: [],
    });
  });

  test.each(INHERITED_PROPERTY_NAMES)(
    "a label named %s is read back as its own attribute",
    (name: string) => {
      const labels: JSONObject = {};
      Object.defineProperty(labels, name, {
        value: "v",
        enumerable: true,
        writable: true,
        configurable: true,
      });

      const read: SeriesLabelAttributes = recorded({
        [name]: "v",
      }).attributesOf(labels);

      expect(Object.keys(read.attributes)).toEqual([name]);
      expect(
        Object.prototype.hasOwnProperty.call(read.attributes, name),
      ).toBe(true);
      expect(read.notCarried).toEqual([]);
    },
  );

  test.each(INHERITED_PROPERTY_NAMES)(
    "a label named %s that no row had is left out, never read off what every object inherits",
    (name: string) => {
      const labels: JSONObject = {};
      Object.defineProperty(labels, name, {
        value: "v",
        enumerable: true,
        writable: true,
        configurable: true,
      });

      expect(new PromQLLabelOrigins().attributesOf(labels)).toEqual({
        attributes: {},
        notCarried: [name],
      });
    },
  );
});
