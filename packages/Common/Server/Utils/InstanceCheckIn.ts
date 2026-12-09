/*
 * Where every self-hosted install checks in once a day (the Workers'
 * InstanceCheckIn:CheckIn job). oneuptime.com keeps one record per instance
 * URL, so it knows which installs still run and on which release, and can
 * reach the admins who registered them about a security issue. The Network
 * check asks whether the server reaches it, unless DISABLE_INSTANCE_CHECK_IN
 * turns the check-in off (#12982).
 */
export const INSTANCE_CHECK_IN_URL: string =
  "https://oneuptime.com/api/open-source-deployment/check-in";
