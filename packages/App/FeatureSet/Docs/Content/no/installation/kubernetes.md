# Kubernetes og Helm

Kjør OneUptime på din egen Kubernetes-klynge med Helm-chartet. OneUptime-serveren din leverer selv denne siden, så den åpnes uten forbindelse til internett og beskriver chartet for versjonen du kjører. Hver verdi chartet tar, står i chartets egen dokumentasjon på [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installer chartet](#installer-chartet): Én verdifil og to kommandoer.
- [Ta sikkerhetskopi av dataene dine](#ta-sikkerhetskopi-av-dataene-dine): PostgreSQL og ClickHouse, til lagring utenfor klyngen.
- [Ta vare på nøklene dine](#ta-vare-på-nøklene-dine): Det sikkerhetskopiene dine ikke kan leses uten.
- [Troubleshooting](#troubleshooting): What diagnose.sh and the pods' logs say when something does not work.
:::

## Installer chartet

Lag en `values.yaml` med domenenavnet eller IP-adressen folk skal bruke, uten `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

Installer deretter chartet:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Det virket når** `kubectl get pods` viser hver pod som `Running` og adressen åpner OneUptime. [Selv-hosting-veiledning](/docs/installation/self-hosting-guide) fortsetter derfra: HTTPS, administratorkontoen, og e-post, SMS og anrop.

To check it from inside the cluster, run `helm test my-oneuptime --logs`. It asks OneUptime what is wrong with itself, such as a database it cannot reach or a migration that failed, and prints each problem with its fix. The setup steps a new server still has open, such as email and HTTPS, are listed and do not fail it.

### Create the admin account

The first account on a new server becomes its master admin, and only the sign-up link that holds the server's setup token can create it. The chart keeps the token in the `my-oneuptime-secrets` Secret, and `helm install` prints the command that prints the link:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

To have OneUptime create the account as it starts, with no browser, put its password in a Secret and name it in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Once the server has an account, neither is used, and you can delete that Secret. To have sign-up off from the first start, so that only people invited to a project can create an account, also set `disableSignup: true`. OneUptime reads it once, while the server is new: from then on, **Let people sign up** under **Settings > Authentication** in the Admin Dashboard decides.

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

## Ta sikkerhetskopi av dataene dine

OneUptime lagrer dataene sine på klyngens persistente volumer: PostgreSQL har prosjektene, monitorene, hendelsene, statussidene og brukerne dine, og ClickHouse loggene, sporene og målingene dine. Ta sikkerhetskopi av begge til lagring utenfor klyngen, på en av disse måtene:

- **Planlagte sikkerhetskopier i Enterprise Edition.** Sett dem opp i Admin Dashboard under **Innstillinger > Sikkerhetskopier**. Se [Sikkerhetskopier](/docs/installation/backups).
- **Skyleverandørens sikkerhetskopier av de persistente volumene**, for eksempel planlagte øyeblikksbilder av PostgreSQL- og ClickHouse-diskene.
- **CloudNativePGs sikkerhetskopier med volum-øyeblikksbilder**, når PostgreSQL kjører på CloudNativePG-operatoren. Slå dem på i `values.yaml`, og bruk deretter endringen:

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Med denne tidsplanen tas det sikkerhetskopi av PostgreSQL hver dag kl. 03:00. CloudNativePG sletter ikke gamle volum-øyeblikksbilder, så slett selv dem du ikke lenger trenger.

OneUptime ser ikke sikkerhetskopier som lages utenfor OneUptime. Når dine kjører, klikker du **Denne serveren sikkerhetskopieres** ved punktet Sikkerhetskopier på siden **Serveroppsett** i Admin Dashboard. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

## Ta vare på nøklene dine

Det OneUptime krypterer, kan bare leses med den `encryptionSecret` det ble kryptert med. Sett `oneuptimeSecret` og `encryptionSecret` selv i `values.yaml`, så ingen oppgradering erstatter dem, og ta vare på en kopi sammen med sikkerhetskopiene dine, utenfor klyngen:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Troubleshooting

Start with [`diagnose.sh`](#check-your-installation): it names most problems, each with its fix. To see the errors each of OneUptime's pods logged in the last hour too, each line with its pod and its time, add `--logs`. `--since` reads further back, and `--component` reads one component's pods, such as nginx's:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

It reads every replica and every container, init containers too, and for a container that restarted, the run before the restart, whose log says why it stopped. Each component shows its last 10 errors and how many there were. Without the script, `kubectl` reads the same logs, as every pod of OneUptime carries the label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, `kubectl logs` reads only the last 10 lines of each log unless `--tail=-1` says otherwise, and stops at the first pod still starting unless `--ignore-errors` says otherwise.

:::details A pod is not ready, and its log says what it waits for
As it starts, each pod of the app, the workers, the telemetry writer and ingest waits until PostgreSQL, Valkey and ClickHouse answer, so Kubernetes does not restart it. Its log says which one it waits for and why, such as a password the database refuses:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

Fix what the line names in `values.yaml`, then run `helm upgrade`.
:::

:::details A pod restarts again and again
`kubectl get pods` shows how often each pod restarted. The log of the run before the last restart says why it stopped:

```bash
kubectl logs <pod> --previous
```

`diagnose.sh` names a container in a crash loop, how its last run ended and the first error line of that run's log.
:::

:::details helm upgrade returned, but the new pods are not ready
With the chart's default `migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies the new release's database migrations in the background, and the new pods wait for them, not ready, while the old pods keep serving. `diagnose.sh` says when the Job failed, with the end of its log, or has run for more than 15 minutes.
:::

## Neste trinn

:::cards
- [Selv-hosting-veiledning](/docs/installation/self-hosting-guide): Fra en tom klynge til en server som varsler deg.
- [Oppgradering](/docs/installation/upgrading): Ta sikkerhetskopi før hver oppgradering.
- [Sikkerhetskopier](/docs/installation/backups): De planlagte sikkerhetskopiene i Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
