/*
 * WHERE AN OUTAGE NOTIFICATION SAYS TO LOOK (#12790).
 *
 * Every outage notification about something OneUptime Health explains ends
 * with this sentence (ServerAlerts, FindingAlerts, GlobalRunnerHeartbeats,
 * GlobalProbesDisconnected).
 * The job that sends them puts OneUptime Health's own address in its place
 * (linkServerAlertSeeWhy), so an SMS, a push or an email opens it in one
 * tap; without an address - a server with no HOST - the sentence stays.
 *
 * The address ends the sentence, with no full stop after it: phones that
 * turn an address into a link would take the full stop as part of it.
 */
export const SERVER_ALERT_SEE_WHY: string =
  "See OneUptime Health in the Admin Dashboard.";

export const getServerAlertSeeWhyAt: (healthUrl: string) => string = (
  healthUrl: string,
): string => {
  return `See OneUptime Health: ${healthUrl}`;
};

// The words with OneUptime Health's address wherever they say to see it.
export const linkServerAlertSeeWhy: (
  text: { title: string; body: string },
  healthUrl: string | null | undefined,
) => { title: string; body: string } = (
  text: { title: string; body: string },
  healthUrl: string | null | undefined,
): { title: string; body: string } => {
  if (!healthUrl) {
    return text;
  }

  return {
    title: text.title,
    body: text.body
      .split(SERVER_ALERT_SEE_WHY)
      .join(getServerAlertSeeWhyAt(healthUrl)),
  };
};
