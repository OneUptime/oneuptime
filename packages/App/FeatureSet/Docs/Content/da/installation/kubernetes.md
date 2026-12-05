# Kubernetes og Helm

Kør OneUptime på din egen Kubernetes-klynge med Helm-chartet. Din OneUptime-server leverer selv denne side, så den åbner uden forbindelse til internettet og beskriver chartet til den version, du kører. Hver værdi, chartet tager, står i chartets egen dokumentation på [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installér chartet](#installér-chartet): Én værdifil og to kommandoer.
- [Tag backup af dine data](#tag-backup-af-dine-data): PostgreSQL og ClickHouse, til lager uden for klyngen.
- [Gem dine nøgler](#gem-dine-nøgler): Det, dine sikkerhedskopier ikke kan læses uden.
- [Overvåg OneUptime udefra](#overvåg-oneuptime-udefra): Hør om det, når det stopper, fra et andet sted.
:::

## Installér chartet

Opret en `values.yaml` med det domænenavn eller den IP-adresse, folk skal bruge, uden `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

Installér derefter chartet:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Det virkede, når** `kubectl get pods` viser hver pod som `Running`, og adressen åbner OneUptime. [Selv-hosting-guide](/docs/installation/self-hosting-guide) fortsætter derfra: HTTPS, administratorkontoen samt e-mail, SMS og opkald.

For at tjekke det inde fra klyngen skal du køre `helm test my-oneuptime --logs`. Den spørger OneUptime, hvad der er galt med det, fx en database, det ikke kan nå, eller en migrering, der fejlede, og udskriver hvert problem med dets løsning. De opsætningstrin, en ny server stadig har åbne, såsom e-mail og HTTPS, bliver vist og får ikke testen til at fejle.

### Opret administratorkontoen

Den første konto på en ny server bliver dens masteradministrator, og kun tilmeldingslinket med serverens opsætningstoken kan oprette den. Chartet gemmer tokenet i Secret'en `my-oneuptime-secrets`, og `helm install` udskriver den kommando, der udskriver linket:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

For at få OneUptime til at oprette kontoen, når det starter, helt uden browser, skal du lægge adgangskoden i en Secret og angive den i `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Når serveren har en konto, bruges ingen af delene, og du kan slette den Secret. For at have tilmelding slået fra fra første start, så kun folk, der er inviteret til et projekt, kan oprette en konto, skal du også sætte `disableSignup: true`. OneUptime læser det én gang, mens serveren er ny: derefter er det **Tillad tilmelding** under **Indstillinger > Godkendelse** i Admin Dashboard, der bestemmer.

## Tag backup af dine data

OneUptime gemmer sine data på klyngens persistente volumener: PostgreSQL rummer dine projekter, monitorer, hændelser, statussider og brugere, og ClickHouse dine logs, traces og metrikker. Tag backup af begge til lager uden for klyngen, på en af disse måder:

- **Planlagte sikkerhedskopier i Enterprise Edition.** Sæt dem op i Admin Dashboard under **Indstillinger > Sikkerhedskopier**. Se [Sikkerhedskopier](/docs/installation/backups).
- **Din cloududbyders backup af de persistente volumener**, for eksempel planlagte snapshots af PostgreSQL- og ClickHouse-diskene.
- **CloudNativePG's backup med volume-snapshots**, når PostgreSQL kører på CloudNativePG-operatoren. Slå den til i `values.yaml`, og anvend så ændringen:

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

Med denne tidsplan tages der backup af PostgreSQL hver dag kl. 03:00. CloudNativePG sletter ikke gamle volume-snapshots, så slet selv dem, du ikke længere har brug for.

### Fortæl OneUptime om dine sikkerhedskopier

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

Punktet Sikkerhedskopier på siden **Serveropsætning** i Admin Dashboard viser så, hvornår den seneste sikkerhedskopi blev færdig. Det siger det, når den seneste fejlede, og viser dine sikkerhedskopier som forældede, når ingen er blevet færdig i 7 dage.

Med CloudNativePG's sikkerhedskopier slået til fortæller chartet OneUptime om dem for dig: hver time melder et lille CronJob, hvordan den nyeste gik. Sæt `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` for at slå det fra.

Med Velero tilføjer du en post-backup-hook til din Schedule. Velero kører den i OneUptimes app-pod, som har klyngenøglen, efter at den har taget backup af den pod. Den fortæller OneUptime, at en sikkerhedskopi kørte, men ikke om hver del af den virkede:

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

## Gem dine nøgler

Det, OneUptime krypterer, kan kun læses med den `encryptionSecret`, det blev krypteret med. Sæt selv `oneuptimeSecret` og `encryptionSecret` i `values.yaml`, så ingen opgradering erstatter dem, og gem en kopi sammen med dine sikkerhedskopier, uden for klyngen:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Overvåg OneUptime udefra

OneUptime fortæller sine masteradministratorer, når dets e-mail, dets sonder eller dets databaser fejler, men det fortæller det indefra. Når klyngen, PostgreSQL, Valkey eller worker-pods'ene stopper, kan intet derinde fortælle det til nogen. Så overvåg det også fra et andet sted: fra OneUptime Cloud, fra en anden OneUptime eller fra en hvilken som helst oppetidstjeneste.

Send et heartbeat: en anmodning, som OneUptime sender hvert minut, mens det har det godt, altså mens PostgreSQL, ClickHouse og Valkey svarer, og en server tager dets baggrundsjobs. På OneUptime Cloud eller en anden OneUptime [opretter du en monitor for indgående anmodninger](/docs/monitor/incoming-request-monitor#opret-en-monitor-for-indgående-anmodninger), der går offline, når der ikke kommer nogen anmodning, som i [Alarmér, når pings stopper](/docs/monitor/incoming-request-monitor#markér-som-offline-hvis-der-ikke-er-noget-heartbeat-i-10-minutter-en-dødmandsknap). Læg dens heartbeat-URL i `values.yaml`, og anvend så ændringen:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Hver anmodning er en POST af OneUptime-versionen og intet andet. Øverst på **OneUptime-tilstand** i Admin Dashboard står, hvornår den seneste blev sendt, og hvad URL'en svarede.

Ret også en HTTP-monitor mod `https://<host>/status/health`. Den svarer `200`, så længe intet på **OneUptime-tilstand** skal rettes, og `503`, så længe noget skal, eller så længe OneUptime ikke kan afgøre det. Den kræver ingen login, så den siger ikke mere end `ok`, `degraded` eller `unknown`. `/status/database`, `/status/global-cache` og `/status/analytics-database` svarer `200`, så længe PostgreSQL, Valkey og ClickHouse gør.

## Næste trin

:::cards
- [Selv-hosting-guide](/docs/installation/self-hosting-guide): Fra en tom klynge til en server, der tilkalder dig.
- [Opgradering](/docs/installation/upgrading): Tag backup før hver opgradering.
- [Sikkerhedskopier](/docs/installation/backups): Enterprise Editions planlagte sikkerhedskopier.
:::
