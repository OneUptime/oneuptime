import HostProbeMetrics, {
  HostProbeMetricsPayload,
} from "../../../../Server/Utils/HostCollection/HostProbeMetrics";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

describe("HostProbeMetrics", () => {
  test("strips spoofed host.name, oneuptime.*, service.*, k8s.*, and container.* attributes and stamps authoritative host.name", () => {
    const raw: JSONArray = [
      {
        resource: {
          attributes: [
            { key: "host.name", value: { stringValue: "spoofed-host" } },
            { key: "service.name", value: { stringValue: "phantom-svc" } },
            { key: "oneuptime.agent.version", value: { stringValue: "9.9.9" } },
            { key: "k8s.node.name", value: { stringValue: "node-1" } },
            { key: "container.id", value: { stringValue: "abc123" } },
            { key: "host.arch", value: { stringValue: "amd64" } },
          ],
        },
        scopeMetrics: [
          {
            metrics: [
              {
                name: "system.cpu.utilization",
                gauge: {
                  dataPoints: [{ asDouble: 0.42 }, { asDouble: 0.15 }],
                },
              },
            ],
          },
        ],
      },
    ];

    const payload: HostProbeMetricsPayload = HostProbeMetrics.prepare({
      resourceMetrics: raw,
      hostIdentifier: "Prod-Web-01.Internal",
      osType: "linux",
    });

    expect(payload.resourceCount).toBe(1);
    expect(payload.datapointCount).toBe(2);

    const firstResource: JSONObject = (
      payload.resourceMetrics[0] as JSONObject
    )["resource"] as JSONObject;
    const attrs: Array<JSONObject> = firstResource[
      "attributes"
    ] as Array<JSONObject>;
    const keys: Array<string> = attrs.map((a: JSONObject): string => {
      return a["key"] as string;
    });

    expect(keys).toEqual(["host.arch", "host.name", "os.type"]);
    expect(
      (
        attrs.find((a: JSONObject): boolean => {
          return a["key"] === "host.name";
        })?.["value"] as JSONObject
      )["stringValue"],
    ).toBe("prod-web-01.internal");
    expect(
      (
        attrs.find((a: JSONObject): boolean => {
          return a["key"] === "os.type";
        })?.["value"] as JSONObject
      )["stringValue"],
    ).toBe("linux");
  });

  test("drops empty resource entries and handles undefined input safely", () => {
    expect(
      HostProbeMetrics.prepare({
        resourceMetrics: undefined,
        hostIdentifier: "web-01",
      }),
    ).toEqual({
      resourceMetrics: [],
      resourceCount: 0,
      datapointCount: 0,
    });

    expect(
      HostProbeMetrics.prepare({
        resourceMetrics: [
          {
            resource: { attributes: [] },
            scopeMetrics: [
              { metrics: [{ name: "empty", gauge: { dataPoints: [] } }] },
            ],
          },
        ],
        hostIdentifier: "web-01",
      }),
    ).toEqual({
      resourceMetrics: [],
      resourceCount: 0,
      datapointCount: 0,
    });
  });
});
