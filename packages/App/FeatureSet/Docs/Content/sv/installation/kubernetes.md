# Kubernetes och Helm

Kör OneUptime på ditt eget Kubernetes-kluster med Helm-diagrammet. Din OneUptime-server levererar själv den här sidan, så den öppnas utan anslutning till internet och beskriver diagrammet för den version du kör. Varje värde som diagrammet tar finns i diagrammets egen dokumentation på [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installera diagrammet](#installera-diagrammet): En värdefil och två kommandon.
- [Säkerhetskopiera dina data](#säkerhetskopiera-dina-data): PostgreSQL och ClickHouse, till lagring utanför klustret.
- [Spara dina nycklar](#spara-dina-nycklar): Det som dina säkerhetskopior inte kan läsas utan.
- [Övervaka OneUptime utifrån](#övervaka-oneuptime-utifrån): Få veta när det stannar, från något annat ställe.
:::

## Installera diagrammet

Skapa en `values.yaml` med domännamnet eller IP-adressen som man kommer att använda, utan `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

Installera sedan diagrammet:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Det fungerade när** `kubectl get pods` visar varje pod som `Running` och adressen öppnar OneUptime. [Guide för självhosting](/docs/installation/self-hosting-guide) fortsätter därifrån: HTTPS, administratörskontot, och e-post, sms och samtal.

För att kontrollera det inifrån klustret kör du `helm test my-oneuptime --logs`. Det frågar OneUptime vad som är fel med det, till exempel en databas som det inte når eller en migrering som misslyckades, och skriver ut varje problem med dess lösning. De installationssteg som en ny server fortfarande har kvar, som e-post och HTTPS, listas och får inte testet att misslyckas.

### Skapa administratörskontot

Det första kontot på en ny server blir dess huvudadministratör, och bara registreringslänken med serverns installationstoken kan skapa det. Diagrammet sparar token i Secret-objektet `my-oneuptime-secrets`, och `helm install` skriver ut kommandot som skriver ut länken:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

För att låta OneUptime skapa kontot när det startar, helt utan webbläsare, lägger du lösenordet i en Secret och anger den i `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

När servern har ett konto används ingen av dem, och du kan ta bort den Secret. För att ha registrering avstängd från första start, så att bara personer som bjudits in till ett projekt kan skapa ett konto, sätter du också `disableSignup: true`. OneUptime läser det en gång, medan servern är ny: därefter är det **Tillåt registrering** under **Inställningar > Autentisering** i Admin Dashboard som bestämmer.

## Säkerhetskopiera dina data

OneUptime sparar sina data på klustrets beständiga volymer: PostgreSQL innehåller dina projekt, monitorer, incidenter, statussidor och användare, och ClickHouse dina loggar, spårningar och mätvärden. Säkerhetskopiera båda till lagring utanför klustret, på något av dessa sätt:

- **Schemalagda säkerhetskopior i Enterprise Edition.** Ställ in dem i Admin Dashboard under **Inställningar > Säkerhetskopior**. Se [Säkerhetskopior](/docs/installation/backups).
- **Din molnleverantörs säkerhetskopior av de beständiga volymerna**, till exempel schemalagda ögonblicksbilder av PostgreSQL- och ClickHouse-diskarna.
- **CloudNativePG:s säkerhetskopior med volymögonblicksbilder**, när PostgreSQL körs på CloudNativePG-operatorn. Slå på dem i `values.yaml` och tillämpa sedan ändringen:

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

Med det här schemat säkerhetskopieras PostgreSQL varje dag kl. 03:00. CloudNativePG tar inte bort gamla volymögonblicksbilder, så ta själv bort dem du inte längre behöver.

### Berätta för OneUptime om dina säkerhetskopior

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

Punkten Säkerhetskopior på sidan **Serverkonfiguration** i Admin Dashboard visar då när den senaste säkerhetskopian blev klar. Den säger till när den senaste misslyckades, och visar dina säkerhetskopior som inaktuella när ingen har blivit klar på 7 dagar.

Med CloudNativePG:s säkerhetskopior påslagna berättar diagrammet om dem för OneUptime åt dig: varje timme rapporterar ett litet CronJob hur den senaste gick. Sätt `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` för att stänga av det.

Med Velero lägger du till en post-backup-hook i ditt Schedule. Velero kör den i OneUptimes app-pod, som har klusternyckeln, efter att ha säkerhetskopierat den podden. Den berättar för OneUptime att en säkerhetskopiering kördes, men inte om varje del av den fungerade:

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

## Spara dina nycklar

Det som OneUptime krypterar kan bara läsas med den `encryptionSecret` det krypterades med. Ställ själv in `oneuptimeSecret` och `encryptionSecret` i `values.yaml`, så att ingen uppgradering ersätter dem, och spara en kopia med dina säkerhetskopior, utanför klustret:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Övervaka OneUptime utifrån

OneUptime meddelar sina huvudadministratörer när dess e-post, dess sonder eller dess databaser slutar fungera, men det meddelar dem inifrån. När klustret, PostgreSQL, Valkey eller worker-poddarna stannar kan inget därinne säga till någon. Övervaka det därför också från något annat ställe: från OneUptime Cloud, från en andra OneUptime eller från valfri drifttidstjänst.

Skicka ett heartbeat: en begäran som OneUptime skickar varje minut medan det mår bra, det vill säga medan PostgreSQL, ClickHouse och Valkey svarar och en server tar dess bakgrundsjobb. I OneUptime Cloud eller en annan OneUptime [skapar du en monitor för inkommande förfrågningar](/docs/monitor/incoming-request-monitor#skapa-en-monitor-för-inkommande-förfrågningar) som går offline när ingen begäran kommer in, som i [Larma när pingarna slutar](/docs/monitor/incoming-request-monitor#markera-som-offline-om-inget-heartbeat-kommit-på-10-minuter-ett-dödmansgrepp). Lägg dess heartbeat-URL i `values.yaml` och tillämpa sedan ändringen:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Varje begäran är en POST av OneUptime-versionen och inget annat. Överst på **OneUptime-hälsa** i Admin Dashboard står när den senaste skickades och vad URL:en svarade.

Rikta också en HTTP-monitor mot `https://<host>/status/health`. Den svarar `200` så länge inget på **OneUptime-hälsa** behöver åtgärdas, och `503` så länge något behöver det, eller så länge OneUptime inte kan avgöra det. Den kräver ingen inloggning, så den säger inte mer än `ok`, `degraded` eller `unknown`. `/status/database`, `/status/global-cache` och `/status/analytics-database` svarar `200` så länge PostgreSQL, Valkey och ClickHouse gör det.

## Nästa steg

:::cards
- [Guide för självhosting](/docs/installation/self-hosting-guide): Från ett tomt kluster till en server som larmar dig.
- [Uppgradering](/docs/installation/upgrading): Säkerhetskopiera före varje uppgradering.
- [Säkerhetskopior](/docs/installation/backups): Enterprise Editions schemalagda säkerhetskopior.
:::
