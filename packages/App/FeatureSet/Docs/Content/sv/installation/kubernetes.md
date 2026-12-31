# Kubernetes och Helm

Kör OneUptime på ditt eget Kubernetes-kluster med Helm-diagrammet. Din OneUptime-server levererar själv den här sidan, så den öppnas utan anslutning till internet och beskriver diagrammet för den version du kör. Varje värde som diagrammet tar finns i diagrammets egen dokumentation på [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installera diagrammet](#installera-diagrammet): En värdefil och två kommandon.
- [Säkerhetskopiera dina data](#säkerhetskopiera-dina-data): PostgreSQL och ClickHouse, till lagring utanför klustret.
- [Spara dina nycklar](#spara-dina-nycklar): Det som dina säkerhetskopior inte kan läsas utan.
- [Övervaka OneUptime utifrån](#övervaka-oneuptime-utifrån): Få veta när det stannar, från något annat ställe.
- [Felsökning](#felsökning): diagnose.sh, poddarnas loggar, OneUptime-hälsa och vad du ska kontrollera först.
:::

## Installera diagrammet

Skapa en `values.yaml` med domännamnet eller IP-adressen som man kommer att använda, utan `http://`, och vilken storlek som ska köras:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` bestämmer storleken på varje pod och volym. `small` kör en pod av varje tjänst, för ett team eller för att prova. `medium` kör två av varje, med autoskalning, för produktion. Med `scale: auto` väljer diagrammet mellan de två utifrån klustrets noder. [Dimensionering](/docs/installation/sizing) säger hur mycket telemetri var och en behåller. Utan `scale` kör varje tjänst en pod med lite CPU och minne, och installationsanteckningarna säger vad det utelämnar. Eller låt ett skript läsa av ditt kluster och skriva `values.yaml` åt dig: se [Eller låt configure.sh skriva den](#eller-låt-configuresh-skriva-den).

Installera sedan diagrammet:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Det fungerade när** `kubectl get pods` visar varje pod som `Running` och adressen öppnar OneUptime. [Guide för självhosting](/docs/installation/self-hosting-guide) fortsätter därifrån: HTTPS, administratörskontot, och e-post, sms och samtal.

För att kontrollera det inifrån klustret kör du `helm test my-oneuptime --logs`. Det frågar OneUptime vad som är fel med det, till exempel en databas som det inte når eller en migrering som misslyckades, och skriver ut varje problem med dess lösning. De installationssteg som en ny server fortfarande har kvar, som e-post och HTTPS, listas och får inte testet att misslyckas.

### Eller låt configure.sh skriva den

`configure.sh` läser av ditt kluster, ställer samma frågor som Docker Compose-installationsprogrammet och skriver en kommenterad `values.yaml` för diagrammet:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

Det frågar efter adressen som man öppnar; hur man når OneUptime (diagrammets egen lastbalanserare, din ingress-kontroller, din Gateway eller en port på varje nod); var HTTPS avslutas (vid diagrammets gateway med ett certifikat från Let's Encrypt, vid din ingress-kontroller, Gateway eller proxy, eller ingenstans); storleken; dina egna databaser, om du har några; och om ett GitOps-verktyg installerar diagrammet. Varje fråga föreslår det svar som passar det kluster det läste av.

Det läser klustret i `kubectl`s aktuella kontext med `kubectl get` och ändrar ingenting där:

- noderna, för att se vilket moln de kör i och vad `scale: auto` skulle välja utifrån dem;
- om en `LoadBalancer`-Service får en adress där: ett molns lastbalanserare, MetalLB eller Cilium;
- ingress-klasserna, Gateways och cert-managers ClusterIssuers;
- StorageClasses: när ingen är standard säger det det och föreslår dem som finns;
- namnrymdens Pod Security-nivå, och om klustret är OpenShift eller GKE Autopilot;
- om KEDA eller CloudNativePG redan kör där;
- vad adressen slår upp till.

Värdena som det skriver anger med ett ord vardera hur man når OneUptime och var TLS avslutas, `exposure` och `tls`, med en kommentar vid varje inställning. Det kontrollerar dem mot diagrammet med `helm template` och skriver sedan ut kommandot `helm upgrade --install` som installerar OneUptime med dem. Det frågar inte efter något lösenord och skriver inget till en fil. Dina egna databaser och ett GitOps-verktyg som renderar diagrammet med `helm template` behöver Secrets, och för dem skriver det `oneuptime-secrets.sh`, de `kubectl create secret`-kommandon som körs en gång före den första installationen.

För att köra det utan frågor, till exempel i CI, anger du `ONEUPTIME_HOST` och alla andra svar som variabler; `bash configure.sh --help` listar dem:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

Det kräver `kubectl` och `helm` samt bash 3.2 eller senare, macOS `/bin/bash`. Utan ett kluster som det kan nå skriver det värdena enbart utifrån dina svar.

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

### Kontrollera din installation

När något inte fungerar kör du `diagnose.sh` på en dator vars `kubectl` når klustret. Det kontrollerar en Helm-installation som doctor kontrollerar Docker Compose: varje pod och varför en inte startar, en uppgradering som har fastnat, PostgreSQL, ClickHouse och Valkey, vad OneUptime säger är fel med sig självt, adressen som folk öppnar och dess certifikat, och ingressen. Det läser bara, och slutar med vad det hittade, det värsta först, vart och ett med sin lösning. Varje OneUptime levererar skriptet för sin egen version:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Det hittar själv Helm-releasen och dess namnrymd; ange dem med `--namespace` och `--release` när det inte kan. Medan OneUptime inte svarar laddar du ned skriptet från `https://oneuptime.com/install/diagnose`, den senaste versionens, som även kontrollerar tidigare versioner. Det avslutas med `1` när något behöver åtgärdas, och med `2` när det inte kunde köra en kontroll.

### Kontrollera den utan bash

På en dator utan bash, Windows inräknat, kontrollerar [OneUptime CLI](/docs/cli/index) releasen med enbart `kubectl`:

```bash
oneuptime doctor --kubernetes
```

Det hittar releasen och dess namnrymd som `diagnose.sh` gör, och tar `--namespace`, `--release`, `--context`, `--logs` och `--json` som det gör. Det kontrollerar det som går fel först, med de id:n som `diagnose.sh` ger sina fynd och samma slutkoder: varje podd och varför en inte startar, noderna, migrate-jobbet vid en uppgradering, volymerna, autoskalningen, vad diagrammet hittade i dina värden, vad OneUptime säger är fel med sig självt, och adressen som användarna öppnar, från din dator. `diagnose.sh` kontrollerar också databaserna inifrån deras poddar, resursanvändningen och ingressen, och skriver supportpaketet.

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

Med det här schemat säkerhetskopieras PostgreSQL varje dag kl. 03:00. CloudNativePG tar inte bort gamla volymögonblicksbilder, så ta själv bort dem du inte längre behöver. [Katastrofåterställning](/docs/installation/disaster-recovery) säger hur mycket varje sätt kan förlora och hur du övar en återställning.

### Berätta för OneUptime om dina säkerhetskopior

OneUptime kan inte se dina ögonblicksbilder om de inte säger till. Låt ditt säkerhetskopieringsverktyg köra det här kommandot varje gång en säkerhetskopiering blir klar, med `failed` i stället för `succeeded` för en som misslyckades:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

Kommandot körs i OneUptimes app-pod, som har klusternyckeln, och berättar för OneUptime att en säkerhetskopiering blev klar just då. Kör det var som helst där `kubectl` når ditt kluster.

Kommandot kan också ange hur stor säkerhetskopian var, med `--size-bytes`, och när den blev klar, med `--finished-at`, till exempel `--finished-at 2026-12-04T03:00:00Z`. Utan `--finished-at` använder OneUptime tidpunkten då kommandot körs.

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
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

Med något annat verktyg avslutar du skriptet som kör dina säkerhetskopieringar med kommandot, så att även en misslyckad säkerhetskopiering säger till:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

Om dina säkerhetskopieringar inte kan köra kommandot klickar du i stället på **Den här servern säkerhetskopieras** på punkten Säkerhetskopior, och OneUptime litar på ditt ord.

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

Varje begäran är en POST av OneUptime-versionen och inget annat. Överst på **OneUptime-hälsa** i administratörspanelen står när den senaste skickades och vad URL:en svarade.

När monitorns projekt [kräver en hemlighet vid varje begäran](/docs/monitor/incoming-request-monitor#kräv-en-hemlighet-vid-varje-begäran), eller en annan tjänst vill ha en bearer-token, anger du även den hemligheten. Varje begäran har den då med som `Authorization: Bearer`, och ingen annan adress får den:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

Utan en hemlighet, eller med en felaktig, svarar ett sådant projekt `401`, och **OneUptime-hälsa** säger det.

URL:en innehåller monitorns nyckel, så diagrammet sparar den i en Secret, precis som hemligheten, och OneUptimes poddar läser båda där. Vill du i stället använda en egen Secret lägger du URL:en i den under nyckeln `heartbeatUrl` och hemligheten, om det finns en, under `heartbeatSecret`. Ange sedan bara den Secreten:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

Rikta också en HTTP-monitor mot `https://<host>/status/health`. Den svarar `200` så länge inget på **OneUptime-hälsa** behöver åtgärdas, och `503` så länge något behöver det, eller så länge OneUptime inte kan avgöra det. Den kräver ingen inloggning, så den säger inte mer än `ok`, `degraded` eller `unknown`. `/status/database`, `/status/global-cache` och `/status/analytics-database` svarar `200` så länge PostgreSQL, Valkey och ClickHouse gör det.

## Felsökning

Börja med [`diagnose.sh`](#kontrollera-din-installation), på en dator vars `kubectl` når klustret. Det kontrollerar poddarna, databaserna, volymerna, ingressen och adressen som folk öppnar, och skriver sedan ut vad OneUptime säger är fel med sig självt, vart och ett med sin lösning och en länk till sin guide:

```bash
bash diagnose.sh
```

Administratörspanelen listar samma fynd överst på **OneUptime-hälsa**, och [OneUptime-hälsa](/docs/self-hosted/oneuptime-health) förklarar vart och ett, med kommandona som bekräftar och åtgärdar det. `helm test my-oneuptime --logs` frågar OneUptime efter dem inifrån klustret, utan att något behöver laddas ned.

För att också se felen som var och en av OneUptimes poddar loggade under den senaste timmen, varje rad med sin pod och sin tid, lägger du till `--logs`. `--since` läser längre tillbaka, och `--component` läser en komponents poddar, till exempel nginx:s:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

Det läser varje replik och varje container, även init-containrar, och för en container som startade om, körningen före omstarten, vars logg säger varför den stoppade. Varje komponent visar sina senaste 10 fel och hur många de var. Utan skriptet läser `kubectl` samma loggar, eftersom varje pod i OneUptime har etiketten `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

Med en etikett läser `kubectl logs` bara de sista 10 raderna i varje logg om inte `--tail=-1` säger något annat, och stannar vid den första pod som fortfarande startar om inte `--ignore-errors` säger något annat.

### Vad diagrammet varnar för

`helm install` och `helm upgrade` slutar med diagrammets varningar om dina värden: inkommande e-post som avvisas, inställningar som inte längre når cachen, en andra väg in förbi din ingress-kontroller, autoskalning som inte kan fungera, med mera. De rullar förbi i en CI-logg, och Argo CD och Flux visar dem aldrig. Diagrammet skriver dem också till ConfigMap-objektet `<release>-chart-findings`, som app-poddarna monterar: **OneUptime-hälsa** listar varje varning med dess lösning, och `diagnose.sh` skriver ut dem före allt annat.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Ändra värdet som varje varning nämner i dina Helm-värden och kör `helm upgrade`, eller synkronisera applikationen i Argo CD: en varning försvinner när diagrammet renderas utan den. När **OneUptime-hälsa** säger att varningarna inte kunde läsas kör du `helm upgrade` eller synkroniserar igen, så att diagrammet skriver ConfigMap-objektet på nytt.

### Poddar är inte redo

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** ingen nod har den CPU eller det minne som podden begär, eller så är dess volymanspråk inte bundet. `kubectl describe pod` säger vilket.
- **Running, men inte redo:** när den startar väntar varje pod för appen, arbetarna, telemetry writer och ingest tills PostgreSQL svarar, så att Kubernetes inte startar om den. Dess logg säger varför den väntar, till exempel ett lösenord som databasen nekar. Åtgärda det som raden nämner i dina Helm-värden och kör sedan `helm upgrade`. Ingen pod väntar på ClickHouse eller Valkey: när någon av dem inte svarar säger poddens logg och **OneUptime Health** det. Efter en uppgradering väntar de nya poddarna också på versionens migreringar: se [Migrate-jobbet misslyckades](#migrate-jobbet-misslyckades).
- **CrashLoopBackOff:** loggen från körningen före den senaste omstarten säger varför den stoppade, och `diagnose.sh` nämner containern, hur dess senaste körning slutade och den första felraden i den körningens logg. `OOMKilled` i `kubectl describe pod` betyder att den behöver mer minne: höj `resources.limits.memory` i dess avsnitt av dina Helm-värden och kör sedan `helm upgrade`.
- **ImagePullBackOff:** klustret kan inte hämta imagen. Kontrollera att dess noder når registret.

Vad appens poddar väntar på, i deras logg:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### Migrate-jobbet misslyckades

Med diagrammets standardvärde `migrate.hook: false` returnerar `helm upgrade` direkt: migrate-jobbet tillämpar den nya versionens databasmigreringar i bakgrunden, och de nya poddarna väntar på dem, inte redo, medan de gamla poddarna fortsätter att svara. Med `migrate.hook: true` väntar `helm upgrade` på jobbet och misslyckas när det misslyckas. `diagnose.sh` säger när jobbet har misslyckats, med slutet av dess logg, eller har kört i mer än 15 minuter. Läs dess logg:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Åtgärda det som loggen nämner och kör sedan migreringarna igen, som [Kör migreringarna igen](/docs/installation/upgrading#kör-migreringarna-igen) visar.

### Adressen öppnas inte, eller dess certifikat är inte betrott

`diagnose.sh` anropar adressen som folk öppnar, inifrån klustret och från din dator, och säger vad det hittade. Titta sedan på det som står framför OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

Med en egen ingress-kontroller (`ingress.enabled`) kontrollerar du att Ingress-resursen har en adress och att dess värd är ditt `host`. Med cert-manager säger `kubectl describe certificate` varför ett certifikat inte utfärdades eller förnyades. [Slå på HTTPS](/docs/installation/self-hosting-guide#slå-på-https) går igenom varje sätt.

### En volym är full

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Höj volymens storlek i dina Helm-värden, `postgresql.primary.persistence.size` eller `clickhouse.persistence.size`, och kör sedan `helm upgrade`: diagrammet utökar anspråket på plats när dess lagringsklass tillåter det. Automatisk rensning, på sidan **ClickHouse** i OneUptime-hälsa, hindrar ClickHouses disk från att bli full.

### Bakgrundsjobb körs inte

`app`-poddarna kör bakgrundsjobben, om inte `worker.enabled` flyttar dem till `my-oneuptime-worker`-poddar. Medan ingen pod tar en kös jobb väntar utlarmningar och aviseringar:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[När ingen server arbetar med köerna](/docs/self-hosted/architecture#när-ingen-server-arbetar-med-köerna) säger hur du får dem att tas om hand igen.

### Liveuppdateringar når inte webbläsaren

Sidorna uppdateras av sig själva via en WebSocket till `/realtime/socket`, eller med long polling där en WebSocket inte kan öppnas. Diagrammets gateway skickar vidare båda, och håller varje sidas long polling-förfrågningar på en och samma app-pod. Bakom en egen ingress-kontroller kontrollerar du att:

- Ingress-resursen pekar mot gatewayen, vilket den gör om du inte anger `ingress.serviceName`;
- kontrollern skickar vidare headrarna `Upgrade` och `Connection`: ingress-nginx och Traefik gör det som standard;
- kontrollern håller en anslutning öppen i mer än en minut. Med `ingress.className: nginx` sätter diagrammet tidsgränser på 300 sekunder. För en annan kontroller anger du dess tidsgränser för läsning och sändning till över 60 sekunder i `ingress.annotations` och kör sedan `helm upgrade`.

Överst på **OneUptime-hälsa** testar OneUptime liveuppdateringar från din webbläsare och säger vad som stoppade dem.

## Nästa steg

:::cards
- [Guide för självhosting](/docs/installation/self-hosting-guide): Från ett tomt kluster till en server som larmar dig.
- [Uppgradering](/docs/installation/upgrading): Säkerhetskopiera före varje uppgradering.
- [Säkerhetskopior](/docs/installation/backups): Enterprise Editions schemalagda säkerhetskopior.
- [Flytta OneUptime](/docs/installation/move): Från Docker Compose eller ett annat kluster, med dina data och dina nycklar.
:::
