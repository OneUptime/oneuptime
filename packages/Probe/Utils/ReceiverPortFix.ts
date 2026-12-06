/*
 * What a receiver that could not open its port tells the person to do, in
 * the words of where they set this probe (#12979).
 *
 * Docker Compose runs the bundled probes with PROBE_CONFIG_ENV_PREFIX
 * (GLOBAL_PROBE_1 for probe-1), and docker-compose.base.yml hands each the
 * receiver settings of config.env under that prefix:
 * GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT is probe-1's
 * PROBE_SYSLOG_RECEIVER_PORT. Setting PROBE_SYSLOG_RECEIVER_PORT in
 * config.env would change nothing. There the probe uses the server's own
 * network and may not open a port below 1024. Anywhere else - a probe run
 * with docker run, or by the Helm chart - the probe's own variables are the
 * ones to set, and each receiver says so in its own words.
 */

export interface ReceiverPortSettings {
  // Whose settings in config.env this probe is set by, if Compose runs it.
  configEnvPrefix: string | null;
  // The settings of the port that could not be opened, without "PROBE_".
  portSettings: Array<string>;
  // The setting that turns the receiver off, without "PROBE_".
  enabledSetting: string;
  // What it turns off: "syslog receiver", "flow collector".
  receiver: string;
  // Whether 0 closes the port alone, as for the flow collector's three.
  zeroClosesIt?: boolean | undefined;
}

export interface FlowCollectorPorts {
  netFlowPort: number;
  ipfixPort: number;
  sFlowPort: number;
}

export default class ReceiverPortFix {
  /*
   * The fix for a probe Docker Compose runs, naming its own settings in
   * config.env, or null for any other probe.
   */
  public static inConfigEnv(data: ReceiverPortSettings): string | null {
    const prefix: string | null = data.configEnvPrefix;

    if (!prefix) {
      return null;
    }

    const ports: string = data.portSettings
      .map((setting: string): string => {
        return `${prefix}_${setting}`;
      })
      .join(" or ");
    const zero: string = data.zeroClosesIt ? ", or to 0 to close it" : "";

    return `Fix: set ${ports} in config.env to a free port above 1024${zero}, or ${prefix}_${data.enabledSetting}=false to turn the ${data.receiver} off, then run npm start.`;
  }

  /*
   * The flow collector's settings of one of its ports: more than one when
   * two are set to the same number, which the collector opens once.
   */
  public static flowPortSettingsOf(
    port: number,
    ports: FlowCollectorPorts,
  ): Array<string> {
    const settings: Array<string> = [];

    if (ports.netFlowPort === port) {
      settings.push("NETFLOW_RECEIVER_PORT");
    }

    if (ports.ipfixPort === port) {
      settings.push("IPFIX_RECEIVER_PORT");
    }

    if (ports.sFlowPort === port) {
      settings.push("SFLOW_RECEIVER_PORT");
    }

    return settings.length > 0
      ? settings
      : ["NETFLOW_RECEIVER_PORT", "IPFIX_RECEIVER_PORT", "SFLOW_RECEIVER_PORT"];
  }
}
