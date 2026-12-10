/*
 * THE NETWORK CHECK (#12778), AS NETWORK & DOMAINS SAYS IT.
 *
 * Whether OneUptime's server can look up and reach each host its settings
 * use - the mail server or provider, Twilio or the SMS gateway, the chat
 * apps, Let's Encrypt, the update server, the LLM providers, the license
 * server - is the Outbound card of Network & domains (#12982), which reads
 * what the last check found (GET /admin/health/network) and runs them all
 * again (POST). What it finds is also on What needs attention, for a
 * feature that is set up.
 *
 * The landing page drew a card of its own for the same check; it said what
 * Network & domains and the findings say, and is gone (#13558). These are
 * the words the two shared.
 */

export const NETWORK_CHECK_API_ROUTE: string = "/admin/health/network";

export const NETWORK_CHECK_COPY: {
  notChecked: string;
  nothingToCheck: string;
  checkedAt: string;
  resolvers: string;
} = {
  notChecked: "Not checked in the last day.",
  nothingToCheck:
    "Nothing to check: no feature that connects outside this server is set up.",
  checkedAt: "Checked {{time}}.",
  resolvers: "DNS servers: {{resolvers}}",
};
