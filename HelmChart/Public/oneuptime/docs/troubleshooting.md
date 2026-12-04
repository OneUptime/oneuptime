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

Before those, it prints what the chart found wrong with your values when it
last rendered them: the warnings `helm install` and `helm upgrade` print at the
end of their output (ACTION REQUIRED, WARNING, IGNORED VALUES, DEPRECATED and
the notes worth a look), which scroll away in a CI log and which Argo CD never
shows. The chart renders them into the ConfigMap `<release>-chart-findings`,
which the script reads with `kubectl` alone, so it prints them when no app pod
runs too. The app reads the same ConfigMap, and **OneUptime Health** lists each
of them with its fix. `kubectl get configmap <release>-chart-findings -o yaml`
shows them too.

When `encryptionSecret` is not the key the database was encrypted with - after
a reinstall that made a new `<release>-secrets` Secret, for example - the app,
the workers and the migrate Job stop at start, so nothing is written with the
wrong key. The script finds the reason in their logs and says which value to
set back. To start them with the key they have anyway, set
`ALLOW_ENCRYPTION_SECRET_MISMATCH` to `"true"` in the chart's `extraEnv`; see
[Secrets](https://oneuptime.com/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database).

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
