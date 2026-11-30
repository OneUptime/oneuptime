# Cron Job Monitor

A Cron Job monitor watches a scheduled job. You tell OneUptime when the job should run, and the job reports each run to the monitor's URLs. OneUptime raises an incident when a run is missed, fails, or takes too long, and resolves it when the next run goes well.

It builds on the [Incoming Request Monitor](/docs/monitor/incoming-request-monitor): it uses the same secret key and the same `/heartbeat` URL, and adds a schedule, run durations and failure detection.

## Creating a Cron Job monitor

Go to **Monitors** and click **Create Monitor**. Under **Monitor Type**, pick **Cron Job**, enter a **Name**, then set the **Schedule**: a five-field cron expression such as `0 2 * * *` for every day at 02:00. The monitor's page shows the URLs to ping.

Under **More fields** you can also set:

- **Timezone**: The timezone the schedule is read in. Defaults to UTC.
- **Grace period (minutes)**: How long after its scheduled time a run may still report in before it counts as missed.
- **Max duration (minutes)**: How long a run may take, from its start ping to its finish. Leave empty for no limit.

## The ping URLs

Your monitor has three URLs, built from its secret key:

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

Replace `https://oneuptime.com` with your OneUptime instance URL if self-hosted. Send **GET** or **POST** requests.

- **start** marks the beginning of a run. It is optional, but without it OneUptime cannot tell how long a run took.
- **success** marks a run that ended well. A plain `/heartbeat/YOUR_SECRET_KEY` request means the same.
- **fail** marks a run that ended badly.

Add `?exitCode=N` to any of them to report the job's exit code. A non-zero exit code counts as a failure, whatever URL was called. Whatever you send as the body is kept as the run's log and appears in the monitor's logs.

If a new run starts while another is still running, the latest start wins. A success ping with no start ping counts as a run whose duration is unknown.

## Reporting a run

Wrap your job so it reports before and after:

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

To send the tail of the job's output with the result:

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## What counts as a failure

- **Missed run**: a scheduled time passed by more than the grace period and the job has not been heard from since. Times before the monitor was created never count. While a run is still going and a maximum duration is set, no run counts as missed: a run that hangs is reported as too long instead.
- **Failed run**: the last run ended with a fail ping or a non-zero exit code.
- **Run too long**: the run in progress, or the last one, went over the maximum duration.

The monitor checks the schedule every minute, so a missed or overrunning run is noticed within about a minute.

## Criteria

A new Cron Job monitor starts with two criteria. The monitor goes **Offline**, and an incident opens, when any one of these checks is true: **Cron Job Run Missed**, **Cron Job Run Failed**, **Cron Job Run Too Long**. It goes back to **Online**, and the incident resolves itself, when all three are false.

You can edit these criteria like any other: for example, remove **Cron Job Run Too Long** to ignore slow runs, or add a **JavaScript Expression** filter on the log your job sends.

> [!NOTE]
> The secret key in the URL is the credential. Anyone who knows it can report runs for the monitor, so treat it as a secret. To replace it, use **Reset Incoming Request Secret Key** on the monitor's **Settings** page, then update the job.
