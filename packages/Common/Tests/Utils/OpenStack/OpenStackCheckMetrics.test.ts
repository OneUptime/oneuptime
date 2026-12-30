import { describe, expect, test } from "@jest/globals";
import { getOpenStackMetricByMetricName } from "../../../Types/Monitor/OpenStackMetricCatalog";
import { OpenStackCheckMetric } from "../../../Utils/OpenStack/OpenStackCheckMetrics";

/*
 * What the checks say as series. #5750 builds SLOs and status pages on these names, so they are held
 * here word for word: a test failing below is an upgrade someone has to be told about.
 */

describe("the names", () => {
  test("are these, for anyone building on them", () => {
    expect(Object.values(OpenStackCheckMetric).sort()).toEqual([
      "openstack_check_api_duration_seconds",
      "openstack_check_api_success",
      "openstack_check_certificate_expiry_days",
      "openstack_check_lifecycle_janitor_removed",
      "openstack_check_lifecycle_leftovers",
      "openstack_check_lifecycle_phase_success",
      "openstack_check_lifecycle_refused",
      "openstack_check_lifecycle_run_age_seconds",
      "openstack_check_lifecycle_run_duration_seconds",
      "openstack_check_lifecycle_step_duration_seconds",
      "openstack_check_lifecycle_step_success",
      "openstack_check_lifecycle_success",
      "openstack_check_token_duration_seconds",
      "openstack_check_token_success",
    ]);
  });

  test("each is in the catalogue, in its own category", () => {
    for (const metric of Object.values(OpenStackCheckMetric)) {
      expect(getOpenStackMetricByMetricName(metric)?.category).toBe("Checks");
    }
  });
});
