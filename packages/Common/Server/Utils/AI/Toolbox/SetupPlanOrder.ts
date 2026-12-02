/*
 * The order a plan's parts run in once approved: the people it invites
 * first, so the policy can page them (#7242); who is paged next, so the
 * monitor's first incident already has someone to page - a new policy,
 * people added to one (#7244), and how pages reach the person (#7454);
 * then the monitors - a website's, a service's (#7243); then the status
 * page that shows them.
 *
 * In a file of its own that imports nothing, and that is load-bearing: each
 * setup action reads its place here as its module loads (its setupAction's
 * planOrder), and SetupPlan, where it was declared, imports the services,
 * so a setup action's module loaded while SetupPlan was still loading read
 * it as undefined and threw ("Cannot read properties of undefined (reading
 * 'invitation')", with SetupPlan loaded first), and whether the setup
 * actions loaded at all depended on which file loaded first (#11566). Read
 * from here, it is whole in any load order. SetupPlan still exports it.
 */
export const SETUP_PLAN_ORDER: {
  invitation: number;
  paging: number;
  onCallPolicyPeople: number;
  setupHealthFix: number;
  howToReachMe: number;
  websiteMonitoring: number;
  monitor: number;
  serviceMonitor: number;
  slo: number;
  statusPage: number;
  statusPageMonitors: number;
} = {
  invitation: 5,
  paging: 10,
  onCallPolicyPeople: 12,
  setupHealthFix: 14,
  howToReachMe: 15,
  websiteMonitoring: 20,
  monitor: 22,
  serviceMonitor: 25,
  slo: 28,
  statusPage: 30,
  statusPageMonitors: 40,
};
