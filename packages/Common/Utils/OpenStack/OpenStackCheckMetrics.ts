/*
 * WHAT THE CHECKS SAY AS SERIES: THE NAMES #5750 BUILDS SLOS AND STATUS PAGES ON, SO NEVER RENAMED.
 *
 * Built on the server from what a probe reported, not by the probe. So it is one path whichever
 * check reported, a value is what these rules made of a bounded report and not whatever a probe
 * sent, and the lifecycle check's verdict can go out with every API check.
 *
 * Why with every API check. A lifecycle run reports every 30 minutes, and an alert reads a window
 * of at least three collections, so read as they arrive it would take an hour and a half to open an
 * incident, and as long to close one. So what the newest run found is said again each minute, by
 * each API check, for as long as it is the newest:
 *
 *   openstack_check_lifecycle_success{...} at any moment reads whether the last run to finish
 *   passed. So its average over a month is how much of the month a user could have booted.
 *
 * An incident opens within minutes of a failed run and closes within minutes of a good one, by the
 * rules every other template goes by. A verdict older than two and a half intervals is no longer
 * said, because silence is not recovery: an open incident stays open, and a run that never reported
 * is not read as one that passed. The API checks stop too if the probe dies, for the same result.
 */

export enum OpenStackCheckMetric {
  // 1 when Keystone issued a token, 0 when not. One series per region, all saying the same.
  TokenSuccess = "openstack_check_token_success",
  TokenDuration = "openstack_check_token_duration_seconds",
  // 1 when a service answered its read, or refused this credential: its API is working.
  ApiSuccess = "openstack_check_api_success",
  ApiDuration = "openstack_check_api_duration_seconds",
  // Days until an endpoint's certificate expires, negative once it has.
  CertificateExpiry = "openstack_check_certificate_expiry_days",
  // 1 when the last finished run of a region passed every step, 0 when one failed.
  LifecycleSuccess = "openstack_check_lifecycle_success",
  // 1 or 0 for what each phase last came to: boot, floating_ip, volume, cleanup, credential.
  LifecyclePhaseSuccess = "openstack_check_lifecycle_phase_success",
  // 1 or 0 for each step of the last finished run.
  LifecycleStepSuccess = "openstack_check_lifecycle_step_success",
  // How long each step of the last finished run took.
  LifecycleStepDuration = "openstack_check_lifecycle_step_duration_seconds",
  LifecycleRunDuration = "openstack_check_lifecycle_run_duration_seconds",
  // How long ago the last finished run finished.
  LifecycleRunAge = "openstack_check_lifecycle_run_age_seconds",
  // What the last run could not delete, and what the janitor removed at its start.
  LifecycleLeftovers = "openstack_check_lifecycle_leftovers",
  LifecycleJanitorRemoved = "openstack_check_lifecycle_janitor_removed",
  // 1 while this check's credential is one it refuses to write with, so no run has a verdict.
  LifecycleRefused = "openstack_check_lifecycle_refused",
}
