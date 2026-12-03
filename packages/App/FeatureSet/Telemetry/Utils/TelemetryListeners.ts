import logger from "Common/Server/Utils/Logger";

/*
 * THE TELEMETRY LISTENERS OF THEIR OWN: OTLP over gRPC on port 4317, and
 * MQTT on 1883 and over WebSocket at /mqtt (#12135).
 *
 * Only a process that takes traffic from outside listens on them: the App
 * container of Docker Compose, and the Helm chart's app and ingest pods
 * (RECEIVES_INGRESS_TRAFFIC, true unless set to "false"). The telemetry
 * writer and worker pods set it to "false", and nothing connects to them on
 * these ports: each loaded the four OTLP .proto files and opened both
 * listeners anyway. The HTTP routes are mounted on every process that
 * starts Telemetry, whichever it is: the telemetry writer serves its insert
 * endpoint among them.
 */
export default class TelemetryListeners {
  // Whether it started them.
  public static async start(data: {
    receivesIngressTraffic: boolean;
    startGrpcServer: () => void;
    startMqttServer: () => Promise<void>;
  }): Promise<boolean> {
    if (!data.receivesIngressTraffic) {
      logger.info(
        "RECEIVES_INGRESS_TRAFFIC=false: no OTLP gRPC listener on 4317 and no MQTT listener, as nothing outside reaches this process.",
        { service: "telemetry" },
      );
      return false;
    }

    data.startGrpcServer();
    await data.startMqttServer();
    return true;
  }
}
