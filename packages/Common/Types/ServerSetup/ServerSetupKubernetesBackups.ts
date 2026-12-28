import { translationKey } from "../Translator";

/*
 * WHAT THE BACKUPS ITEM SAYS OF A KUBERNETES INSTALL'S OWN BACKUPS (#12904).
 *
 * OneUptime cannot see the snapshots a Kubernetes install backs up with,
 * so they tell it: the chart's CronJob reports CloudNativePG's backups
 * every hour, and any other tool runs `oneuptime backup-check-in` in the
 * app's pod (Types/Backup/BackupScriptRun, `"source": "kubernetes"`). The item is
 * then measured, as `npm run backup`'s is: done, failing, or out of date a
 * week after the last backup finished. These are its words where they
 * differ from SERVER_SETUP_STATUS_WORDS: what made the backups, and where
 * to look when the last one failed - in the cluster, not on the server.
 *
 * Pure: the server, the Admin Dashboard and their tests read it.
 */
export const SERVER_SETUP_KUBERNETES_BACKUP_WORDS: {
  done: string;
  failed: string;
  commandChanged: string;
} = {
  done: translationKey("Backed up, as your Kubernetes backups reported."),
  // Under "Failing: the last backup failed on {{time}}.".
  failed: translationKey(
    "Your backups reported that the last one failed. Your backup tool says why: kubectl get backups.postgresql.cnpg.io lists the chart's CloudNativePG backups, with the error of each one that failed.",
  ),
  /*
   * Of backups that reported to a release before 18.8.0 and not since
   * (#18753): the command was a script of the image's Node.js, which is gone.
   */
  commandChanged: translationKey(
    "From OneUptime 18.8 on, your backups report with another command: in your backup jobs and in Velero's hook, change node scripts/backup-check-in.js to oneuptime backup-check-in.",
  ),
};
