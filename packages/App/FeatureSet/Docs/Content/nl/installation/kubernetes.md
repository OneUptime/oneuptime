# Kubernetes en Helm

Draai OneUptime op uw eigen Kubernetes-cluster met de Helm-chart. Uw OneUptime-server serveert deze pagina zelf, dus hij opent ook zonder verbinding met internet en beschrijft de chart van de versie die u draait. Elke waarde die de chart aanneemt, staat in de documentatie van de chart zelf, op [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [De chart installeren](#de-chart-installeren): Eén waardenbestand en twee opdrachten.
- [Een back-up van uw gegevens maken](#een-back-up-van-uw-gegevens-maken): PostgreSQL en ClickHouse, naar opslag buiten het cluster.
- [Uw sleutels bewaren](#uw-sleutels-bewaren): Waarzonder uw back-ups niet te lezen zijn.
- [OneUptime van buitenaf bewaken](#oneuptime-van-buitenaf-bewaken): Hoor van elders wanneer het stopt.
:::

## De chart installeren

Maak een `values.yaml` met de domeinnaam of het IP-adres dat men gaat gebruiken, zonder `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

Installeer daarna de chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Het is gelukt als** `kubectl get pods` elke pod als `Running` toont en het adres OneUptime opent. De [Handleiding zelf hosten](/docs/installation/self-hosting-guide) gaat vanaf daar verder: HTTPS, het beheerdersaccount, en e-mail, sms en oproepen.

Om het vanuit het cluster te controleren, voert u `helm test my-oneuptime --logs` uit. Die vraagt OneUptime wat er met zichzelf mis is, zoals een database die het niet bereikt of een migratie die mislukte, en toont elk probleem met de oplossing. De installatiestappen die een nieuwe server nog open heeft, zoals e-mail en HTTPS, worden opgesomd en laten de test niet mislukken.

### Het beheerdersaccount aanmaken

Het eerste account op een nieuwe server wordt de hoofdbeheerder ervan, en alleen de registratielink met het installatietoken van de server kan het aanmaken. De chart bewaart het token in de Secret `my-oneuptime-secrets`, en `helm install` toont de opdracht die de link toont:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Wilt u dat OneUptime het account bij het starten aanmaakt, zonder browser, zet het wachtwoord dan in een Secret en noem die in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Zodra de server een account heeft, wordt geen van beide nog gebruikt en kunt u die Secret verwijderen. Wilt u registratie vanaf de eerste start uit hebben, zodat alleen mensen die voor een project zijn uitgenodigd een account kunnen aanmaken, zet dan ook `disableSignup: true`. OneUptime leest dit één keer, zolang de server nieuw is: daarna beslist **Registratie toestaan** onder **Instellingen > Authenticatie** in het Admin Dashboard.

## Een back-up van uw gegevens maken

OneUptime bewaart zijn gegevens op de persistent volumes van het cluster: PostgreSQL bevat uw projecten, monitors, incidenten, statuspagina's en gebruikers, en ClickHouse uw logs, traces en metrics. Maak van beide een back-up naar opslag buiten het cluster, op een van deze manieren:

- **Geplande back-ups van de Enterprise Edition.** Stel ze in het Admin Dashboard in onder **Instellingen > Back-ups**. Zie [Back-ups](/docs/installation/backups).
- **De back-ups van de persistent volumes door uw cloudprovider**, zoals geplande snapshots van de schijven van PostgreSQL en ClickHouse.
- **De volume-snapshotback-ups van CloudNativePG**, als PostgreSQL op de CloudNativePG-operator draait. Zet ze aan in `values.yaml` en pas de wijziging daarna toe:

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

Met dit schema wordt er elke dag om 03:00 een back-up van PostgreSQL gemaakt. CloudNativePG verwijdert oude volume-snapshots niet, dus verwijder zelf de snapshots die u niet meer nodig hebt.

### OneUptime over uw back-ups vertellen

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

Het onderdeel Back-ups op de pagina **Serverinstelling** van het Admin Dashboard toont dan wanneer de laatste back-up klaar was. Het zegt het als de laatste mislukte, en toont uw back-ups als verouderd als er 7 dagen lang geen klaar is gekomen.

Met de back-ups van CloudNativePG aan vertelt de chart het OneUptime voor u: elk uur meldt een kleine CronJob hoe de nieuwste ging. Zet `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` om dat uit te zetten.

Voeg met Velero een post-back-uphook toe aan uw Schedule. Velero voert die uit in de app-pod van OneUptime, die de clustersleutel heeft, nadat het van die pod een back-up heeft gemaakt. De hook vertelt OneUptime dat er een back-up liep, maar niet of elk deel ervan werkte:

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

## Uw sleutels bewaren

Wat OneUptime versleutelt, is alleen te lezen met het `encryptionSecret` waarmee het is versleuteld. Stel `oneuptimeSecret` en `encryptionSecret` zelf in `values.yaml` in, zodat geen upgrade ze vervangt, en bewaar een kopie bij uw back-ups, buiten het cluster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## OneUptime van buitenaf bewaken

OneUptime laat zijn hoofdbeheerders weten wanneer zijn e-mail, zijn sondes of zijn databases uitvallen, maar het laat dat van binnenuit weten. Als het cluster, PostgreSQL, Valkey of de worker-pods stoppen, kan niets daarbinnen het iemand laten weten. Bewaak het dus ook van ergens anders: vanuit OneUptime Cloud, vanuit een tweede OneUptime of vanuit een willekeurige uptimedienst.

Stuur een heartbeat: een verzoek dat OneUptime elke minuut stuurt zolang het gezond is, dat wil zeggen zolang PostgreSQL, ClickHouse en Valkey antwoorden en een server zijn achtergrondtaken oppakt. Maak in OneUptime Cloud of een andere OneUptime [een monitor voor inkomende verzoeken](/docs/monitor/incoming-request-monitor#een-monitor-voor-inkomende-verzoeken-maken) die offline gaat als er geen verzoek binnenkomt, zoals in [Waarschuwen als de pings stoppen](/docs/monitor/incoming-request-monitor#als-offline-markeren-als-er-10-minuten-geen-heartbeat-komt-een-dodemansknop). Zet de heartbeat-URL ervan in `values.yaml` en pas de wijziging dan toe:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Elk verzoek is een POST van de OneUptime-versie, en verder niets. Bovenaan **OneUptime-gezondheid** in het Admin Dashboard staat wanneer het laatste is verstuurd en wat de URL antwoordde.

Richt daarnaast een HTTP-monitor op `https://<host>/status/health`. Die antwoordt `200` zolang niets op **OneUptime-gezondheid** moet worden opgelost, en `503` zolang er wel iets is, of zolang OneUptime het niet kan zeggen. Hij vraagt niet om aanmelden, dus zegt hij niet meer dan `ok`, `degraded` of `unknown`. `/status/database`, `/status/global-cache` en `/status/analytics-database` antwoorden `200` zolang PostgreSQL, Valkey en ClickHouse dat doen.

## Volgende stappen

:::cards
- [Handleiding zelf hosten](/docs/installation/self-hosting-guide): Van een leeg cluster naar een server die u oproept.
- [Upgraden](/docs/installation/upgrading): Maak een back-up vóór elke upgrade.
- [Back-ups](/docs/installation/backups): De geplande back-ups van de Enterprise Edition.
:::
