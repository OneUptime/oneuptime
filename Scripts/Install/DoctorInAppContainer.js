/*
 * `npm run doctor`'s question to the app, asked inside the app's own
 * container when OneUptime is not ready at the ingress (#12808).
 *
 * DoctorInContainers.js hands this file's text to the container's own
 * Node.js (`docker compose exec -T app node -e <this file>`), so what runs
 * there is exactly what is written here. It asks the app at 127.0.0.1, on
 * the port the container serves on (PORT), with the key the container runs
 * with (ONEUPTIME_SECRET), URI-encoded as every caller sends it, and prints
 * one line: the mark, then JSON - { status, body } of the answer, { error }
 * when none came, or { skipped: true } for a key the app refuses from every
 * caller (unset, "secret" or a please-change-this placeholder). It never
 * prints the key, so the key never leaves the container.
 *
 * Common's ClusterKeyGuard holds it as one of the installation's own tools
 * that present the key (CLUSTER_KEY_ROUTE_TOOL_CALLERS): in the header of
 * one POST to the doctor's path, at the app's own address, following no
 * redirect. Plain Node.js that requires nothing: the container holds none
 * of this folder's scripts.
 */

const port = process.env.PORT || "3002";

// The line the answer is printed on starts with it, as DoctorInContainers.js's APP_ANSWER_MARK.
const ANSWER_MARK = "oneuptime-doctor-answer:";

// How long the app has to answer: within the 30 seconds a command gets.
const ANSWER_TIMEOUT_MS = 20 * 1000;

// The most of an answer printed: the doctor's is a few kilobytes.
const MAXIMUM_BODY_LENGTH = 4 * 1024 * 1024;

let isSaid = false;

// Prints the one answer line, once.
const say = (answer) => {
  if (!isSaid) {
    isSaid = true;
    process.stdout.write(ANSWER_MARK + JSON.stringify(answer) + "\n");
  }
};

/*
 * The rule of EnvironmentConfig.isShippedSecretValue, which this script
 * cannot import: unset or blank, "secret", or a "please-change-this"
 * placeholder. The app refuses such a key from every caller. Common's
 * ClusterKeyGuard runs both over the same values, so they never drift apart.
 */
const isShippedSecretValue = (value) => {
  const trimmed = String(value || "").trim();
  return (
    trimmed === "" ||
    trimmed === "secret" ||
    trimmed.indexOf("please-change-this") !== -1
  );
};

const secret = process.env.ONEUPTIME_SECRET || "";

if (!isShippedSecretValue(secret)) {
  /*
   * The app answers within about 10 seconds, each read it makes under a
   * deadline (#12760): one that takes 20 is stuck. A timer, not a signal on
   * the request: ClusterKeyGuard holds the request that presents the key to
   * its method, headers and redirect. Unref, so an answer ends the script.
   */
  setTimeout(() => {
    say({ error: "ETIMEDOUT" });
    process.exit(0);
  }, ANSWER_TIMEOUT_MS).unref();

  fetch("http://127.0.0.1:" + port + "/api/admin/health/doctor", {
    method: "POST",
    redirect: "manual",
    headers: { clusterkey: encodeURIComponent(secret) },
  })
    .then((response) => {
      return response.text().then((body) => {
        say({
          status: response.status,
          body: body.slice(0, MAXIMUM_BODY_LENGTH),
        });
      });
    })
    .catch((error) => {
      // fetch says why in its error's cause: ECONNREFUSED, for one.
      const cause = (error && error.cause) || error;
      say({ error: (cause && cause.code) || "ERROR" });
    });
} else {
  say({ skipped: true });
}
