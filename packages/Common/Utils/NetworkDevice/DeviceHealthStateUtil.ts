/*
 * How many devices of a site, or of a network, are in each state, as the
 * server counts them (issue #3320): a franchise estate of 949 sites says
 * WHICH sites hold a device that needs attention without first drawing
 * 21,700 device nodes.
 *
 * The server judges each device as the map draws it: by the status its
 * monitor stamped when it is monitor-backed, else by the OUTCOME of its last
 * poll, never by its age. A device nothing says anything about - not polled
 * yet, polled by nobody, or its monitor has not reported - is `unknown`
 * rather than a failure, and an up device with dark ports is `degraded`.
 *
 * The ONE input the map has that these counts do not is the link layer: the
 * map also degrades a node with an operationally-down link attached. The
 * asymmetry is safe in the direction that matters — the device at the other
 * end of a dead link reports its own dark port — but it is why a site's
 * device counts can be very slightly kinder than the map you get when you
 * drill into it, and never the reverse.
 */

/**
 * How many devices in some scope are in each state.
 *
 * `total` is carried rather than derived so a caller can print "4 of 128"
 * without summing four fields, and so a partial rollup (see the
 * truncation flags on the hierarchy endpoint) still reports an honest
 * denominator.
 */
export interface DeviceHealthCounts {
  total: number;
  down: number;
  degraded: number;
  healthy: number;
  unknown: number;
}

/** A fresh, all-zero tally. */
export function emptyDeviceHealthCounts(): DeviceHealthCounts {
  return {
    total: 0,
    down: 0,
    degraded: 0,
    healthy: 0,
    unknown: 0,
  };
}

/** The sum of two tallies, as a new object. */
export function mergeDeviceHealthCounts(
  first: DeviceHealthCounts,
  second: DeviceHealthCounts,
): DeviceHealthCounts {
  return {
    total: first.total + second.total,
    down: first.down + second.down,
    degraded: first.degraded + second.degraded,
    healthy: first.healthy + second.healthy,
    unknown: first.unknown + second.unknown,
  };
}

/**
 * How many devices in this tally need somebody to look at them — the union
 * of down and degraded, which is what every "needs attention" control in
 * the product means by the phrase.
 */
export function deviceAttentionCount(counts: DeviceHealthCounts): number {
  return counts.down + counts.degraded;
}
