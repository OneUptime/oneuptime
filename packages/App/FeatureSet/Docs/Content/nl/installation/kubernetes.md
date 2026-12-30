# Kubernetes en Helm

Draai OneUptime op uw eigen Kubernetes-cluster met de Helm-chart. Uw OneUptime-server serveert deze pagina zelf, dus hij opent ook zonder verbinding met internet en beschrijft de chart van de versie die u draait. Elke waarde die de chart aanneemt, staat in de documentatie van de chart zelf, op [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [De chart installeren](#de-chart-installeren): Eén waardenbestand en twee opdrachten.
- [Een back-up van uw gegevens maken](#een-back-up-van-uw-gegevens-maken): PostgreSQL en ClickHouse, naar opslag buiten het cluster.
- [Uw sleutels bewaren](#uw-sleutels-bewaren): Waarzonder uw back-ups niet te lezen zijn.
- [OneUptime van buitenaf bewaken](#oneuptime-van-buitenaf-bewaken): Hoor van elders wanneer het stopt.
- [Problemen oplossen](#problemen-oplossen): diagnose.sh, de logs van de pods, OneUptime-gezondheid, en wat u eerst controleert.
:::

## De chart installeren

Maak een `values.yaml` met de domeinnaam of het IP-adres dat men gaat gebruiken, zonder `http://`, en de grootte waarop het moet draaien:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` bepaalt de grootte van elke pod en elk volume. `small` draait één pod van elke service, voor één team of een proefperiode. `medium` draait er twee van elk, met autoscaling, voor productie. Met `scale: auto` kiest de chart tussen die twee op basis van de nodes van uw cluster. [Sizing en capaciteitsplanning](/docs/installation/sizing) zegt hoeveel telemetrie elk bewaart. Zonder `scale` draait elke service één pod met weinig CPU en geheugen, en de installatienotities zeggen wat daardoor ontbreekt. Of laat een script uw cluster uitlezen en `values.yaml` voor u schrijven: zie [Of laat configure.sh het schrijven](#of-laat-configuresh-het-schrijven).

Installeer daarna de chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Het is gelukt als** `kubectl get pods` elke pod als `Running` toont en het adres OneUptime opent. De [Handleiding zelf hosten](/docs/installation/self-hosting-guide) gaat vanaf daar verder: HTTPS, het beheerdersaccount, en e-mail, sms en oproepen.

Om het vanuit het cluster te controleren, voert u `helm test my-oneuptime --logs` uit. Die vraagt OneUptime wat er met zichzelf mis is, zoals een database die het niet bereikt of een migratie die mislukte, en toont elk probleem met de oplossing. De installatiestappen die een nieuwe server nog open heeft, zoals e-mail en HTTPS, worden opgesomd en laten de test niet mislukken.

### Of laat configure.sh het schrijven

`configure.sh` leest uw cluster uit, stelt dezelfde vragen als het Docker Compose-installatieprogramma en schrijft een van opmerkingen voorziene `values.yaml` voor de chart:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

Het vraagt naar het adres dat mensen openen; hoe ze OneUptime bereiken (de eigen loadbalancer van de chart, uw ingress-controller, uw Gateway of een poort op elke node); waar HTTPS eindigt (bij de gateway van de chart met een certificaat van Let's Encrypt, bij uw ingress-controller, Gateway of proxy, of nergens); de grootte; eigen databases, als die er zijn; en of een GitOps-tool de chart installeert. Elke vraag stelt het antwoord voor dat past bij het uitgelezen cluster.

Het leest het cluster van de huidige `kubectl`-context uit met `kubectl get` en verandert daar niets:

- de nodes, om te zien op welke cloud ze draaien en wat `scale: auto` op basis daarvan zou kiezen;
- of een `LoadBalancer`-Service daar een adres krijgt: de loadbalancers van een cloud, MetalLB of Cilium;
- de ingress-klassen, Gateways en ClusterIssuers van cert-manager;
- de StorageClasses: als er geen standaard is, meldt het dat en biedt het de aanwezige aan;
- het Pod Security-niveau van de namespace, en of het cluster OpenShift of GKE Autopilot is;
- of KEDA of CloudNativePG daar al draait;
- waar het adres naartoe verwijst.

De waarden die het schrijft geven met één woord elk aan hoe mensen OneUptime bereiken en waar TLS eindigt, `exposure` en `tls`, met een opmerking bij elke instelling. Het controleert ze tegen de chart met `helm template` en toont daarna het `helm upgrade --install`-commando waarmee u OneUptime ermee installeert. Het vraagt om geen enkel wachtwoord en schrijft er geen naar een bestand. Eigen databases, en een GitOps-tool die de chart met `helm template` rendert, hebben Secrets nodig; daarvoor schrijft het `oneuptime-secrets.sh`, met de `kubectl create secret`-commando's die u eenmaal vóór de eerste installatie uitvoert.

Om het zonder vragen uit te voeren, bijvoorbeeld in CI, stelt u `ONEUPTIME_HOST` en elk ander antwoord als variabele in; `bash configure.sh --help` somt ze op:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

Het heeft `kubectl` en `helm` nodig, en bash 3.2 of nieuwer, de `/bin/bash` van macOS. Zonder een bereikbaar cluster schrijft het de waarden uitsluitend op basis van uw antwoorden.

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

### Uw installatie controleren

Werkt er iets niet, voer dan `diagnose.sh` uit op een computer waarvan `kubectl` het cluster bereikt. Het controleert een Helm-installatie zoals de doctor Docker Compose controleert: elke pod en waarom er een niet start, een upgrade die vastzit, PostgreSQL, ClickHouse en Valkey, wat er volgens OneUptime zelf met OneUptime mis is, het adres dat mensen openen en het certificaat ervan, en de ingress. Het leest alleen, en eindigt met wat het vond, het ernstigste eerst, elk met de oplossing. Elke OneUptime serveert het script van zijn eigen versie:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Het vindt de release en de namespace ervan zelf; noem ze met `--namespace` en `--release` als dat niet lukt. Zolang OneUptime niet antwoordt, downloadt u het script van `https://oneuptime.com/install/diagnose`, dat van de nieuwste versie, dat ook eerdere versies controleert. Het eindigt met `1` als er iets moet worden opgelost, en met `2` als het een controle niet kon uitvoeren.

### Controleren zonder bash

Op een computer zonder bash, Windows inbegrepen, controleert de [OneUptime-CLI](/docs/cli/index) de release met alleen `kubectl`:

```bash
oneuptime doctor --kubernetes
```

De CLI vindt de release en de namespace ervan zoals `diagnose.sh` dat doet, en neemt `--namespace`, `--release`, `--context`, `--logs` en `--json` aan zoals dat script. Hij controleert wat als eerste misgaat, met de ID's die `diagnose.sh` aan zijn bevindingen geeft en dezelfde exitcodes: elke pod en waarom er een niet start, de nodes, de migrate-Job van een upgrade, de volumes, autoscaling, wat de chart in uw waarden vond, wat er volgens OneUptime zelf met OneUptime mis is, en het adres dat mensen openen, vanaf uw computer. `diagnose.sh` controleert daarnaast de databases van binnen hun pods, het resourcegebruik en de ingress, en schrijft het ondersteuningspakket.

## Een back-up van uw gegevens maken

OneUptime bewaart zijn gegevens op de persistent volumes van het cluster: PostgreSQL bevat uw projecten, monitoren, incidenten, statuspagina's en gebruikers, en ClickHouse uw logs, traces en metrics. Maak van beide een back-up naar opslag buiten het cluster, op een van deze manieren:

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

Met dit schema wordt er elke dag om 03:00 een back-up van PostgreSQL gemaakt. CloudNativePG verwijdert oude volume-snapshots niet, dus verwijder zelf de snapshots die u niet meer nodig hebt. [Noodherstel](/docs/installation/disaster-recovery) zegt hoeveel elke manier kan verliezen, en hoe u terugzetten oefent.

### OneUptime over uw back-ups vertellen

OneUptime kan uw snapshots niet zien, tenzij ze het vertellen. Laat uw back-uptool deze opdracht uitvoeren telkens wanneer een back-up klaar is, met `failed` in plaats van `succeeded` voor een back-up die mislukte:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

De opdracht draait in de app-pod van OneUptime, die de clustersleutel heeft, en vertelt OneUptime dat er zojuist een back-up klaar is. Voer haar uit waar `kubectl` uw cluster bereikt.

De opdracht kan ook zeggen hoe groot de back-up was, met `--size-bytes`, en wanneer hij klaar was, met `--finished-at`, zoals `--finished-at 2026-12-04T03:00:00Z`. Zonder `--finished-at` neemt OneUptime het tijdstip waarop de opdracht draait.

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
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

Sluit met elk ander hulpmiddel het script dat uw back-ups uitvoert af met de opdracht, zodat ook een mislukte back-up dat zegt:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

Kunnen uw back-ups de opdracht niet uitvoeren, klik dan in plaats daarvan op **Van deze server wordt een back-up gemaakt** bij het onderdeel Back-ups, en OneUptime gelooft u op uw woord.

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

Als het project van de monitor [bij elk verzoek een geheim vereist](/docs/monitor/incoming-request-monitor#bij-elke-aanvraag-een-geheim-vereisen), of een andere dienst om een bearer-token vraagt, stel dan ook dat geheim in. Elk verzoek draagt het dan, als `Authorization: Bearer`, en geen ander adres krijgt het:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

Zonder geheim, of met een verkeerd geheim, antwoordt zo'n project met `401`, en **OneUptime-gezondheid** meldt dat.

De URL bevat de sleutel van de monitor, dus de chart bewaart hem, net als het geheim, in een Secret, en de pods van OneUptime lezen beide daar. Wilt u in plaats daarvan een eigen Secret gebruiken, zet de URL er dan in onder de sleutel `heartbeatUrl` en het geheim, als dat er is, onder `heartbeatSecret`. Noem daarna alleen die Secret:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

Richt daarnaast een HTTP-monitor op `https://<host>/status/health`. Die antwoordt `200` zolang niets op **OneUptime-gezondheid** moet worden opgelost, en `503` zolang er wel iets is, of zolang OneUptime het niet kan zeggen. Hij vraagt niet om aanmelden, dus zegt hij niet meer dan `ok`, `degraded` of `unknown`. `/status/database`, `/status/global-cache` en `/status/analytics-database` antwoorden `200` zolang PostgreSQL, Valkey en ClickHouse dat doen.

## Problemen oplossen

Begin met [`diagnose.sh`](#uw-installatie-controleren), op een computer waarvan `kubectl` het cluster bereikt. Het controleert de pods, de databases, de volumes, de ingress en het adres dat mensen openen, en drukt daarna af wat er volgens OneUptime zelf met OneUptime mis is, elk met de oplossing en een link naar de handleiding ervan:

```bash
bash diagnose.sh
```

Het Admin Dashboard toont dezelfde bevindingen bovenaan **OneUptime-gezondheid**, en [OneUptime-gezondheid](/docs/self-hosted/oneuptime-health) legt elk ervan uit, met de opdrachten die het bevestigen en oplossen. `helm test my-oneuptime --logs` vraagt OneUptime er vanuit het cluster om, zonder iets te downloaden.

Om ook de fouten te zien die elk van de pods van OneUptime het afgelopen uur heeft gelogd, elke regel met de pod en het tijdstip ervan, voegt u `--logs` toe. `--since` leest verder terug, en `--component` leest de pods van één onderdeel, zoals die van nginx:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

Het leest elke replica en elke container, ook init-containers, en voor een container die opnieuw is gestart de run vóór de herstart, waarvan het log zegt waarom hij stopte. Elk onderdeel toont zijn laatste 10 fouten en hoeveel het er waren. Zonder het script leest `kubectl` dezelfde logs, want elke pod van OneUptime heeft het label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

Met een label leest `kubectl logs` alleen de laatste 10 regels van elk log, tenzij `--tail=-1` iets anders zegt, en stopt het bij de eerste pod die nog start, tenzij `--ignore-errors` iets anders zegt.

### Waarvoor de chart waarschuwt

`helm install` en `helm upgrade` eindigen met de waarschuwingen van de chart over uw waarden: inkomende e-mail die wordt geweigerd, instellingen die de cache niet meer bereiken, een tweede ingang langs uw ingress-controller, autoscaling die niet kan werken, en meer. In een CI-log scrollen ze weg, en Argo CD en Flux tonen ze nooit. De chart schrijft ze daarom ook in de ConfigMap `<release>-chart-findings`, die de app-pods koppelen: **OneUptime-gezondheid** noemt elke waarschuwing met de oplossing, en `diagnose.sh` drukt ze af vóór al het andere.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Wijzig de waarde die elke waarschuwing noemt in uw Helm-waarden en voer `helm upgrade` uit, of synchroniseer de applicatie in Argo CD: een waarschuwing verdwijnt zodra de chart zonder haar wordt gerenderd. Zegt **OneUptime-gezondheid** dat het ze niet kon lezen, voer dan opnieuw `helm upgrade` uit of synchroniseer opnieuw, zodat de chart de ConfigMap opnieuw schrijft.

### Pods zijn niet gereed

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** geen node heeft de CPU of het geheugen dat de pod vraagt, of de volumeclaim ervan is niet gebonden. `kubectl describe pod` zegt welke van beide.
- **Running, maar niet gereed:** bij het starten wacht elke pod van de app, de workers, de telemetrie-writer en ingest tot PostgreSQL antwoordt, zodat Kubernetes hem niet opnieuw start. Het log ervan zegt waarom hij wacht, zoals een wachtwoord dat de database weigert. Los op wat de regel noemt in uw Helm-waarden en voer daarna `helm upgrade` uit. Geen enkele pod wacht op ClickHouse of Valkey: antwoordt een van beide niet, dan zeggen het log van de pod en **OneUptime Health** dat. Na een upgrade wachten de nieuwe pods ook op de migraties van de versie: zie [De migrate-Job is mislukt](#de-migrate-job-is-mislukt).
- **CrashLoopBackOff:** het log van de run vóór de laatste herstart zegt waarom hij stopte, en `diagnose.sh` noemt de container, hoe de laatste run ervan eindigde en de eerste foutregel uit het log van die run. `OOMKilled` in `kubectl describe pod` betekent dat hij meer geheugen nodig heeft: verhoog `resources.limits.memory` in zijn sectie van uw Helm-waarden en voer daarna `helm upgrade` uit.
- **ImagePullBackOff:** het cluster kan de image niet ophalen. Controleer of de nodes ervan het register bereiken.

Waarop de pods van de app wachten, in hun log:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### De migrate-Job is mislukt

Met de standaardwaarde `migrate.hook: false` van de chart is `helm upgrade` meteen klaar: de migrate-Job past de databasemigraties van de nieuwe versie op de achtergrond toe, en de nieuwe pods wachten erop, niet gereed, terwijl de oude pods blijven serveren. Met `migrate.hook: true` wacht `helm upgrade` op de Job, en mislukt het wanneer die mislukt. `diagnose.sh` zegt wanneer de Job is mislukt, met het einde van zijn log, of langer dan 15 minuten heeft gedraaid. Lees zijn log:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Los op wat het log noemt en voer daarna de migraties opnieuw uit, zoals [De migraties opnieuw uitvoeren](/docs/installation/upgrading#de-migraties-opnieuw-uitvoeren) laat zien.

### Het adres opent niet, of het certificaat wordt niet vertrouwd

`diagnose.sh` vraagt het adres op dat mensen openen, vanuit het cluster en vanaf uw computer, en zegt wat het vond. Kijk daarna naar wat er vóór OneUptime staat:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

Controleer met uw eigen ingress-controller (`ingress.enabled`) of de Ingress een adres heeft en of de host ervan uw `host` is. Met cert-manager zegt `kubectl describe certificate` waarom een certificaat niet is uitgegeven of verlengd. [HTTPS inschakelen](/docs/installation/self-hosting-guide#https-inschakelen) beschrijft elke manier.

### Een volume is vol

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Verhoog de grootte van het volume in uw Helm-waarden, `postgresql.primary.persistence.size` of `clickhouse.persistence.size`, en voer daarna `helm upgrade` uit: de chart vergroot de claim ter plekke wanneer de storage class dat toestaat. Automatisch opschonen, op de pagina **ClickHouse** van OneUptime-gezondheid, voorkomt dat de schijf van ClickHouse volloopt.

### Achtergrondtaken draaien niet

De `app`-pods draaien de achtergrondtaken, tenzij `worker.enabled` ze naar `my-oneuptime-worker`-pods verplaatst. Zolang geen pod de taken van een wachtrij oppakt, wachten oproepen en meldingen:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[Wanneer geen server de wachtrijen afwerkt](/docs/self-hosted/architecture#wanneer-geen-server-de-wachtrijen-afwerkt) zegt hoe u ze weer laat oppakken.

### Live-updates bereiken de browser niet

Pagina's worden vanzelf bijgewerkt via een WebSocket naar `/realtime/socket`, of door long-polling waar een WebSocket niet kan openen. De gateway van de chart geeft beide door, en houdt de long-polling-verzoeken van elke pagina op één app-pod. Controleer achter uw eigen ingress-controller of:

- de Ingress naar de gateway wijst, zoals hij doet tenzij u `ingress.serviceName` instelt;
- de controller de headers `Upgrade` en `Connection` doorgeeft: ingress-nginx en Traefik doen dat standaard;
- de controller een verbinding langer dan een minuut openhoudt. Met `ingress.className: nginx` stelt de chart time-outs van 300 seconden in. Stel voor een andere controller de lees- en verzendtime-outs ervan in `ingress.annotations` hoger in dan 60 seconden en voer daarna `helm upgrade` uit.

Bovenaan **OneUptime-gezondheid** worden live-updates vanuit uw browser getest, en staat wat ze tegenhield.

## Volgende stappen

:::cards
- [Handleiding zelf hosten](/docs/installation/self-hosting-guide): Van een leeg cluster naar een server die u oproept.
- [Upgraden](/docs/installation/upgrading): Maak een back-up vóór elke upgrade.
- [Back-ups](/docs/installation/backups): De geplande back-ups van de Enterprise Edition.
- [OneUptime verhuizen](/docs/installation/move): Vanuit Docker Compose of een ander cluster, met uw gegevens en uw sleutels.
:::
