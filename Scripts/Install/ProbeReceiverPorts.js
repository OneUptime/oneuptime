"use strict";

/*
 * The ports the bundled probes listen on for what network devices send them,
 * and the settings in config.env that move or close each (#12979).
 *
 * docker-compose.base.yml runs probe-1 and probe-2 on the host's network
 * (network_mode: host), so their receivers - syslog, the flow collector and
 * the SNMP trap receiver - listen on the server's own ports, on every
 * address. When another program holds one, the probe logs that it could not
 * open it, and that receiver stays off while the rest of the probe runs.
 * docker-compose.base.yml hands each probe its GLOBAL_PROBE_<n>_... settings
 * as the probe's own PROBE_... ones, so the fix names those:
 * Tests/Ops/ProbeReceiverPorts.test.js holds every name here to a mapping
 * there and to a line of config.example.env.
 */

/*
 * Each receiver: what the probe logs when it cannot open one of its ports
 * (packages/Probe/Services), the setting of each port with the probe's
 * default for it, and the setting that turns the receiver off.
 */
const PROBE_RECEIVERS = [
  {
    name: "syslog receiver",
    logLine:
      /Syslog receiver could not (?:bind UDP|listen on TCP) port (\d+) \((\w+)\)/,
    rustLogLine: /syslog receiver could not bind UDP\/TCP port/i,
    ports: [{ setting: "SYSLOG_RECEIVER_PORT", defaultPort: 5140 }],
    enabledSetting: "SYSLOG_RECEIVER_ENABLED",
  },
  {
    name: "flow collector",
    logLine: /Flow collector could not bind UDP port (\d+) \((\w+)\)/,
    rustLogLine: /NetFlow collector could not bind UDP port/i,
    ports: [
      { setting: "NETFLOW_RECEIVER_PORT", defaultPort: 2055 },
      { setting: "IPFIX_RECEIVER_PORT", defaultPort: 4739 },
      { setting: "SFLOW_RECEIVER_PORT", defaultPort: 6343 },
    ],
    enabledSetting: "NETFLOW_RECEIVER_ENABLED",
    zeroClosesOne: true,
  },
  {
    name: "SNMP trap receiver",
    logLine: /SNMP trap receiver could not bind UDP port (\d+) \((\w+)\)/,
    rustLogLine: /SNMP trap receiver could not bind UDP port/i,
    ports: [{ setting: "SNMP_TRAP_RECEIVER_PORT", defaultPort: 162 }],
    enabledSetting: "SNMP_TRAP_RECEIVER_ENABLED",
  },
];

// What Rust's ou-probe logs via tracing::warn!(%bind_addr, error = %err, "..."):
const RUST_BIND_ADDR = /\bbind_addr=[^\s]*:(\d{1,5})\b/;
const RUST_ADDR_IN_USE =
  /\b(?:Address already in use|EADDRINUSE|os error 98)\b/i;

/*
 * What Node.js itself says when a port is taken, as an older probe, which let
 * the error stop it, logged it: "listen EADDRINUSE: address already in use
 * 0.0.0.0:5140", "bind EADDRINUSE :::2055". The address ends the line's last
 * ":<port>", and which receiver it was is told by the port.
 */
const NODE_PORT_IN_USE_LINE = /\bEADDRINUSE\b.*:(\d{1,5})\b/;

// "probe-1" -> "GLOBAL_PROBE_1"; null for a service that is not one of them.
const configPrefixOf = (service) => {
  const match = /^probe-(\d+)$/.exec(String(service || ""));

  return match ? `GLOBAL_PROBE_${match[1]}` : null;
};

/*
 * The port a receiver's port setting has on this probe: the one config.env
 * sets, or the probe's default while it is empty, as the probe reads it.
 */
const portOf = (port, prefix, settings) => {
  const value = settings
    ? String(settings.get(`${prefix}_${port.setting}`) || "").trim()
    : "";

  return /^\d+$/.test(value) ? Number(value) : port.defaultPort;
};

/*
 * The receivers whose ports the log says another program holds, each with
 * the port and the settings of it (more than one when two of the flow
 * collector's share a number), in the order the log says them.
 */
const takenReceiverPortsOf = (serviceLogs, prefix, settings) => {
  const taken = [];
  const said = new Set();

  const add = (receiver, port) => {
    const key = `${receiver.name}:${port}`;

    if (said.has(key)) {
      return;
    }

    said.add(key);

    const ports = receiver.ports.filter((entry) => {
      return portOf(entry, prefix, settings) === port;
    });

    taken.push({
      receiver,
      port,
      portSettings: (ports.length > 0 ? ports : receiver.ports).map((entry) => {
        return entry.setting;
      }),
    });
  };

  for (const line of serviceLogs || []) {
    const text = String(line);
    let matched = false;

    for (const receiver of PROBE_RECEIVERS) {
      const match = receiver.logLine.exec(text);

      if (match) {
        matched = true;

        if (match[2] === "EADDRINUSE") {
          add(receiver, Number(match[1]));
        }
      } else if (receiver.rustLogLine && receiver.rustLogLine.test(text)) {
        matched = true;

        const addrMatch = RUST_BIND_ADDR.exec(text);

        if (addrMatch && RUST_ADDR_IN_USE.test(text)) {
          add(receiver, Number(addrMatch[1]));
        }
      }
    }

    const nodeLine = matched ? null : NODE_PORT_IN_USE_LINE.exec(text);

    if (nodeLine) {
      const port = Number(nodeLine[1]);
      const receiver = PROBE_RECEIVERS.find((entry) => {
        return entry.ports.some((each) => {
          return portOf(each, prefix, settings) === port;
        });
      });

      if (receiver) {
        add(receiver, port);
      }
    }
  }

  return taken;
};

/*
 * Pure: what to change when a bundled probe's last lines say another program
 * holds the port one of its receivers listens on, or "" when they do not:
 * that receiver's own settings in config.env - GLOBAL_PROBE_1_... for
 * probe-1 - which docker-compose.base.yml hands the probe. `settings` are
 * config.env's, so a port moved there is matched to its setting.
 */
const probeReceiverPortHint = (service, serviceLogs, settings) => {
  const prefix = configPrefixOf(service);

  if (!prefix) {
    return "";
  }

  return takenReceiverPortsOf(serviceLogs, prefix, settings)
    .map(({ receiver, port, portSettings }) => {
      const moveTo = portSettings
        .map((setting) => {
          return `${prefix}_${setting}`;
        })
        .join(" or ");
      const close = receiver.zeroClosesOne ? ", or to 0 to close it" : "";

      return ` Another program on this server holds port ${port}, where ${service}'s ${receiver.name} listens: set ${moveTo} in config.env to a free port above 1024${close}, or ${prefix}_${receiver.enabledSetting}=false to turn the ${receiver.name} off, then run npm start.`;
    })
    .join("");
};

module.exports = {
  PROBE_RECEIVERS,
  configPrefixOf,
  takenReceiverPortsOf,
  probeReceiverPortHint,
};
