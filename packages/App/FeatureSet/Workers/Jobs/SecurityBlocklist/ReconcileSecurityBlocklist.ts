import RunCron from "../../Utils/Cron";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import SecurityBlocklistReconciler from "Common/Server/Utils/SecurityBlocklist/SecurityBlocklistReconciler";

/*
 * The blocklist kept true at every destination (#10338). A change to a
 * block, or to a destination, queues its project's reconcile at once; each
 * minute this queues what is due besides (#12162,
 * SecurityBlocklistReconciler.queueDueProjects), on the worker queue
 * (RunSecurityBlocklistReconcile): a retry, a destination last read back
 * five minutes ago - which puts back what someone removed at the provider
 * and confirms what holds - a row waiting on its provider, a feed fetched
 * since, a destination's own setup or check. And a whole pass of a tenth
 * of the projects with something to keep, so each gets one every ten
 * minutes. Every project is reached, however many there are (#12379).
 * Nothing is queued while no kind of destination exists.
 */
RunCron(
  "SecurityBlocklist:ReconcileSecurityBlocklist",
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
    timeoutInMS: 5 * 60 * 1000,
  },
  async () => {
    await SecurityBlocklistReconciler.queueDueProjects();
  },
);
