import ProbeImage from "Common/Types/Probe/ProbeImage";

/*
 * The command that runs a custom probe, as the Network area's "Add a probe"
 * dialog and the probe's own page (CustomProbeDocumentation) print it: the
 * same lines as the docs (probe/custom-probe, "Run the probe"), with the
 * probe's ID and key filled in.
 *
 * Host networking on purpose: the probe pings and walks devices on the
 * machine's own network, and takes the SNMP traps, syslog and flow records
 * those devices send to the machine's address - which a container on
 * Docker's bridge network would not receive.
 *
 * Restarted unless stopped, as every way to run a probe is (#12959): a probe
 * started without a restart policy stayed stopped once its host rebooted,
 * or once it crashed or was killed for running out of memory. Docker starts
 * it again after each of those; only someone's `docker stop` keeps it down.
 *
 * The private-network choice is in the command, as install.sh writes it:
 * most custom probes are run to check internal addresses, which a probe
 * refuses until whoever runs it sets this to true. False is the probe's
 * own default, so the line changes nothing until someone changes it.
 *
 * The image is the release this OneUptime runs, as install.sh picks it
 * (#12960, Types/Probe/ProbeImage): `oneuptime/probe:release`, the newest
 * release, can be newer than a self-hosted OneUptime.
 *
 * Plain logic, free of React and of the browser, so App/Tests can read it.
 */

/*
 * The restart policy of every way to run a probe: this command, the docs'
 * Docker and Docker Compose tabs, and the compose file install.sh writes.
 */
export const PROBE_RESTART_POLICY: string = "unless-stopped";

// Whether the probe may check private addresses: off until someone says so.
export const PROBE_PRIVATE_NETWORK_CHOICE: string =
  "PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false";

export interface ProbeRunCommandData {
  probeId: string;
  probeKey: string;
  // Where the probe reaches OneUptime, such as https://oneuptime.com.
  oneUptimeUrl: string;
  /*
   * The release this OneUptime runs: APP_VERSION, as env.js hands it to the
   * page ("" in development). The probe starts from that release's image.
   */
  serverVersion: string;
}

/*
 * The variables a probe behind a proxy adds (the docs' "Connecting through
 * a proxy"), with and without the proxy's own sign-in.
 */
export const PROBE_PROXY_ENVIRONMENT: Array<string> = [
  "HTTP_PROXY_URL=http://proxy.example.com:8080",
  "HTTPS_PROXY_URL=http://proxy.example.com:8080",
  "NO_PROXY=localhost,.internal.example.com",
];

export const PROBE_PROXY_WITH_SIGN_IN_ENVIRONMENT: Array<string> = [
  "HTTP_PROXY_URL=http://username:password@proxy.example.com:8080",
  "HTTPS_PROXY_URL=http://username:password@proxy.example.com:8080",
  "NO_PROXY=localhost,.internal.example.com",
];

// The lines of `docker run`, with more variables after the probe's own.
function getDockerRunLines(
  data: ProbeRunCommandData,
  moreEnvironment: Array<string>,
): Array<string> {
  return [
    `docker run --name oneuptime-probe --network host --restart ${PROBE_RESTART_POLICY} \\`,
    `  -e PROBE_KEY=${data.probeKey} \\`,
    `  -e PROBE_ID=${data.probeId} \\`,
    `  -e ONEUPTIME_URL=${data.oneUptimeUrl} \\`,
    `  -e ${PROBE_PRIVATE_NETWORK_CHOICE} \\`,
    ...moreEnvironment.map((variable: string): string => {
      return `  -e ${variable} \\`;
    }),
    `  -d ${ProbeImage.getImage(data.serverVersion)}`,
  ];
}

/**
 * `docker run` for the probe, one option per line so it reads, copies and
 * edits cleanly.
 */
export function getProbeDockerRunCommand(data: ProbeRunCommandData): string {
  return getDockerRunLines(data, []).join("\n");
}

/**
 * The same command through an HTTP/HTTPS proxy, then through one that asks
 * for a username and password: every line but the last ends with a
 * backslash, so each pastes as one command.
 */
export function getProbeDockerRunCommandsThroughProxy(
  data: ProbeRunCommandData,
): string {
  return [
    "# With HTTP/HTTPS proxy",
    ...getDockerRunLines(data, PROBE_PROXY_ENVIRONMENT),
    "",
    "# With proxy authentication",
    ...getDockerRunLines(data, PROBE_PROXY_WITH_SIGN_IN_ENVIRONMENT),
  ].join("\n");
}
