# Kubernetes og Helm

Kjør OneUptime på din egen Kubernetes-klynge med Helm-chartet. OneUptime-serveren din leverer selv denne siden, så den åpnes uten forbindelse til internett og beskriver chartet for versjonen du kjører. Hver verdi chartet tar, står i chartets egen dokumentasjon på [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installer chartet](#installer-chartet): Én verdifil og to kommandoer.
- [Ta sikkerhetskopi av dataene dine](#ta-sikkerhetskopi-av-dataene-dine): PostgreSQL og ClickHouse, til lagring utenfor klyngen.
- [Ta vare på nøklene dine](#ta-vare-på-nøklene-dine): Det sikkerhetskopiene dine ikke kan leses uten.
- [Overvåk OneUptime utenfra](#overvåk-oneuptime-utenfra): Få vite når det stopper, fra et annet sted.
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

For å sjekke det fra innsiden av klyngen kjører du `helm test my-oneuptime --logs`. Den spør OneUptime hva som er galt med det, for eksempel en database det ikke når, eller en migrering som feilet, og skriver ut hvert problem med løsningen. Oppsettstegene en ny server fortsatt har åpne, som e-post og HTTPS, blir listet opp og får ikke testen til å feile.

### Opprett administratorkontoen

Den første kontoen på en ny server blir hovedadministratoren, og bare registreringslenken med serverens oppsettstoken kan opprette den. Chartet lagrer tokenet i Secret-en `my-oneuptime-secrets`, og `helm install` skriver ut kommandoen som skriver ut lenken:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

For å få OneUptime til å opprette kontoen når det starter, uten nettleser, legger du passordet i en Secret og oppgir den i `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Når serveren har en konto, brukes ingen av dem, og du kan slette den Secret-en. For å ha registrering slått av fra første start, slik at bare folk som er invitert til et prosjekt kan opprette en konto, setter du også `disableSignup: true`. OneUptime leser det én gang, mens serveren er ny: deretter er det **Tillat registrering** under **Innstillinger > Autentisering** i Admin Dashboard som bestemmer.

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

### Fortell OneUptime om sikkerhetskopiene dine

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

Punktet Sikkerhetskopier på siden **Serveroppsett** i Admin Dashboard viser da når den siste sikkerhetskopien ble ferdig. Det sier fra når den siste feilet, og viser sikkerhetskopiene dine som utdaterte når ingen har blitt ferdig på 7 dager.

Med CloudNativePG-sikkerhetskopiene slått på forteller chartet OneUptime om dem for deg: hver time melder en liten CronJob hvordan den nyeste gikk. Sett `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` for å slå det av.

Med Velero legger du til en post-backup-hook i Schedule-en din. Velero kjører den i OneUptimes app-pod, som har klyngenøkkelen, etter at den har sikkerhetskopiert den poden. Den forteller OneUptime at en sikkerhetskopi kjørte, men ikke om hver del av den virket:

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

## Ta vare på nøklene dine

Det OneUptime krypterer, kan bare leses med den `encryptionSecret` det ble kryptert med. Sett `oneuptimeSecret` og `encryptionSecret` selv i `values.yaml`, så ingen oppgradering erstatter dem, og ta vare på en kopi sammen med sikkerhetskopiene dine, utenfor klyngen:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Overvåk OneUptime utenfra

OneUptime sier fra til hovedadministratorene sine når e-posten, sondene eller databasene feiler, men det sier fra innenfra. Når klyngen, PostgreSQL, Valkey eller worker-podene stopper, kan ingenting der inne si fra til noen. Overvåk det derfor også fra et annet sted: fra OneUptime Cloud, fra en annen OneUptime eller fra en hvilken som helst oppetidstjeneste.

Send et heartbeat: en forespørsel OneUptime sender hvert minutt mens det har det bra, altså mens PostgreSQL, ClickHouse og Valkey svarer og en server tar bakgrunnsjobbene. På OneUptime Cloud eller en annen OneUptime [oppretter du en monitor for innkommende forespørsler](/docs/monitor/incoming-request-monitor#opprett-en-monitor-for-innkommende-forespørsler) som går offline når ingen forespørsel kommer inn, som i [Varsle når pingene stopper](/docs/monitor/incoming-request-monitor#marker-som-offline-hvis-det-ikke-kommer-noe-heartbeat-på-10-minutter-en-dødmannsbryter). Legg heartbeat-URL-en dens i `values.yaml`, og bruk deretter endringen:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Hver forespørsel er en POST av OneUptime-versjonen og ingenting annet. Øverst på **OneUptime-tilstand** i Admin Dashboard står det når den siste ble sendt og hva URL-en svarte.

Rett også en HTTP-monitor mot `https://<host>/status/health`. Den svarer `200` så lenge ingenting på **OneUptime-tilstand** må fikses, og `503` så lenge noe må det, eller så lenge OneUptime ikke kan si det. Den krever ingen innlogging, så den sier ikke mer enn `ok`, `degraded` eller `unknown`. `/status/database`, `/status/global-cache` og `/status/analytics-database` svarer `200` så lenge PostgreSQL, Valkey og ClickHouse gjør det.

## Neste trinn

:::cards
- [Selv-hosting-veiledning](/docs/installation/self-hosting-guide): Fra en tom klynge til en server som varsler deg.
- [Oppgradering](/docs/installation/upgrading): Ta sikkerhetskopi før hver oppgradering.
- [Sikkerhetskopier](/docs/installation/backups): De planlagte sikkerhetskopiene i Enterprise Edition.
:::
