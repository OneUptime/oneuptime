# Troubleshooting Performance Issues

If your OneUptime deployment is slow or unhealthy, run the bundled diagnostic
script. It inspects pods, databases (PostgreSQL, ClickHouse, Valkey), storage,
logs, autoscaling, and the ingress, then prints a ranked list of findings with
concrete action steps.

It also prints what OneUptime says is wrong with itself, asked from inside the
app pod: PostgreSQL, ClickHouse and Valkey answer, the migrations, ClickHouse's
disks, the queues, the version, and the server's setup steps such as email and
probes. These are the same findings `npm run doctor` prints on Docker Compose
and the Admin Dashboard shows at the top of **OneUptime Health**.

Then it checks the address people open, the `host` in your values, as the
doctor does on Docker Compose:

- From inside the cluster: whether `host` resolves, the certificate it
  presents (who issued it, which names it covers, until when, and whether it
  is trusted), and whether a request to it reaches this OneUptime rather than
  another server or a default backend. If the ingress or load balancer in
  front of OneUptime changes the host name or drops `X-Forwarded-Proto`, it
  says so.
- From the computer you run it on, with `curl` when it is installed: whether a
  browser there would reach it and accept its certificate.

Every request gives up within seconds, and each problem comes with its fix,
such as `kubectl describe certificate -A` when cert-manager did not issue or
renew the certificate.

The script is **read-only** — it only runs `SELECT` queries and
`kubectl get/logs/exec` commands. It does not modify any cluster state.

## Pods that wait for PostgreSQL, Valkey or ClickHouse

As it starts, each app, worker, telemetry-writer and ingest pod connects to
PostgreSQL, Valkey and ClickHouse. It waits for each one until it answers, so
Kubernetes does not restart it: `/status/live` answers, and `/status/ready`
answers 503 with the one it waits for and why. Its log says the same each time
it tries again, after 5, 10 and 20 seconds, then every 30 seconds:

```text
Waiting for Valkey at oneuptime-valkey.oneuptime.svc.cluster.local:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

`diagnose.sh` prints that cause and what to check. To read it yourself:

```console
kubectl logs deployment/<release>-app -n <namespace> | grep "Waiting for"
```

Fix what the line names in your values, then run `helm upgrade`. To have a pod
exit after a time instead, set `DATASTORE_BOOT_WAIT_TIMEOUT_MS` to that time in
milliseconds in `extraEnv`. An error that waiting cannot fix, such as a failed
database migration, still ends the pod after three more tries.

The ingest pods (`ingest.enabled`, on with the `large` and `petabyte` scale
profiles) do not wait for ClickHouse: they start without it, as they queue
what they receive in Valkey. They try ClickHouse again every 10 seconds and
connect as soon as it answers, without a restart. Until then, a request that
reads or writes ClickHouse, such as the network flows a probe sends, answers
503 with `Retry-After`, and the probe sends it again. The log says so once as
the pod starts, and once when it has connected:

```text
ClickHouse at oneuptime-clickhouse.oneuptime.svc.cluster.local:8123 is not connected: connection refused (ECONNREFUSED). Check that ClickHouse is running, and CLICKHOUSE_HOST and CLICKHOUSE_PORT in config.env (Helm: externalClickhouse.host and externalClickhouse.port). This process (APP_ROLE=ingest) runs on without it: until it connects, its requests that read or write ClickHouse answer 503 with Retry-After. Trying again every 10 s.
```

To read it:

```console
kubectl logs deployment/<release>-ingest -n <namespace> | grep "ClickHouse at"
```

## Pods that restart after an error in OneUptime's code

An error that OneUptime's code does not catch ends the pod's process, and
Kubernetes starts it again: the process cannot know what the error left half
done. Before it exits with code 1, it takes up to 10 seconds to finish its
queue jobs and save the data it holds. Its log has the error, the pod's role,
the version and where in the code the error happened:

```text
Uncaught exception in api (APP_ROLE=worker), version 18.3.1. Exiting with code 1 so Docker or Kubernetes starts it again, after up to 10 s finishing its work and saving its data. Set EXIT_ON_UNCAUGHT_EXCEPTION=false to keep it running instead. TypeError: Cannot read properties of undefined (reading 'id')
    at ...
```

`kubectl get pods -n <namespace>` shows how often each pod restarted. The log
of the container that exited stays until the next restart:

```console
kubectl logs <pod> -n <namespace> --previous | grep -A 20 "Uncaught exception"
```

Send that log with your bug report. To keep pods running after such an error
until it is fixed, set this in your values and run `helm upgrade`:

```yaml
extraEnv:
  - name: EXIT_ON_UNCAUGHT_EXCEPTION
    value: "false"
```

A connection's error that nothing listened for, such as `ECONNRESET`, ends that
connection only: it is logged, and the pod keeps running. A promise rejection
that nothing handled is logged with its stack, on a line that starts with
`Unhandled promise rejection`, and the pod keeps running. To have it exit then
too, set `EXIT_ON_UNHANDLED_REJECTION` to `"true"` in `extraEnv`. The support
bundle in the Admin Dashboard counts both since the pod started.

A queue worker that stops taking jobs while nothing stopped it makes
`/status/live` fail, so Kubernetes restarts that pod too. Its log says which
queue: `Queue worker for <queue> stopped taking jobs`.

## Run it

```console
curl -sLO https://raw.githubusercontent.com/OneUptime/oneuptime/main/HelmChart/Public/diagnose.sh
chmod +x diagnose.sh

# Auto-detects namespace and helm release name
./diagnose.sh

# Or specify them explicitly
./diagnose.sh --namespace my-namespace --release my-oneuptime
```

## Output

The script prints findings as it runs and ends with a summary grouped by
severity (CRITICAL / WARNING / INFO). Each finding includes the affected
component, the symptom, and a specific action — usually the `values.yaml` key to
change and the `helm upgrade` command to apply it.

A full report is saved to `oneuptime-diagnostic-<timestamp>.txt` in your current
directory. Attach this file to support tickets at
[oneuptime.com/support](https://oneuptime.com/support) so we can help diagnose
faster.

## Options

```console
./diagnose.sh --help              # show all flags
./diagnose.sh --no-color          # plain text (for piping/logging)
./diagnose.sh --output report.txt # custom report file path to send to OneUptime support
```
