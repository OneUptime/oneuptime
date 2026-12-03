import { afterEach, describe, expect, test } from "@jest/globals";
import TelemetryListeners from "../../FeatureSet/Telemetry/Utils/TelemetryListeners";
import logger from "Common/Server/Utils/Logger";

/*
 * THE OTLP gRPC AND MQTT LISTENERS, ONLY WHERE TRAFFIC FROM OUTSIDE REACHES
 * THE PROCESS (TelemetryListeners, #12135).
 *
 * The App container of Docker Compose and the Helm chart's app and ingest
 * pods take agents' and collectors' traffic (RECEIVES_INGRESS_TRAFFIC, true
 * unless "false"), and listen on 4317 for OTLP over gRPC and on 1883 and
 * /mqtt for MQTT. The telemetry writer and worker pods set it to "false":
 * no Service or ingress sends them either, and each loaded the four OTLP
 * .proto files and opened both listeners anyway.
 */

type Started = Array<string>;

function listeners(started: Started): {
  startGrpcServer: () => void;
  startMqttServer: () => Promise<void>;
} {
  return {
    startGrpcServer: (): void => {
      started.push("grpc");
    },
    startMqttServer: async (): Promise<void> => {
      started.push("mqtt");
    },
  };
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("TelemetryListeners.start", () => {
  test("a process outside traffic reaches starts the gRPC listener, then MQTT's", async () => {
    const started: Started = [];

    await expect(
      TelemetryListeners.start({
        receivesIngressTraffic: true,
        ...listeners(started),
      }),
    ).resolves.toBe(true);

    expect(started).toEqual(["grpc", "mqtt"]);
  });

  test("a telemetry writer or worker starts neither, and says why", async () => {
    const info: jest.SpiedFunction<typeof logger.info> = jest
      .spyOn(logger, "info")
      .mockImplementation((): void => {});
    const started: Started = [];

    await expect(
      TelemetryListeners.start({
        receivesIngressTraffic: false,
        ...listeners(started),
      }),
    ).resolves.toBe(false);

    expect(started).toEqual([]);
    expect(info).toHaveBeenCalledTimes(1);
    expect(String(info.mock.calls[0]![0])).toContain(
      "RECEIVES_INGRESS_TRAFFIC=false",
    );
    expect(String(info.mock.calls[0]![0])).toContain("4317");
  });

  test("it waits for MQTT's listeners, so the feature set is started only once they are", async () => {
    const started: Started = [];
    let finishMqtt: () => void = (): void => {};

    const starting: Promise<boolean> = TelemetryListeners.start({
      receivesIngressTraffic: true,
      startGrpcServer: (): void => {
        started.push("grpc");
      },
      startMqttServer: (): Promise<void> => {
        return new Promise<void>((resolve: () => void): void => {
          finishMqtt = (): void => {
            started.push("mqtt");
            resolve();
          };
        });
      },
    });

    let settled: boolean = false;
    void starting.then((): void => {
      settled = true;
    });

    await Promise.resolve();
    expect(settled).toBe(false);

    finishMqtt();

    await expect(starting).resolves.toBe(true);
    expect(started).toEqual(["grpc", "mqtt"]);
  });

  test("a listener that fails to start fails the feature set, as before", async () => {
    await expect(
      TelemetryListeners.start({
        receivesIngressTraffic: true,
        startGrpcServer: (): void => {},
        startMqttServer: async (): Promise<void> => {
          throw new Error("port 1883 is taken");
        },
      }),
    ).rejects.toThrow("port 1883 is taken");
  });
});
