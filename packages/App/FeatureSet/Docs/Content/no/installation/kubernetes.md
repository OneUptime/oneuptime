# Kubernetes og Helm

Kjør OneUptime på din egen Kubernetes-klynge med Helm-chartet. OneUptime-serveren din leverer selv denne siden, så den åpnes uten forbindelse til internett og beskriver chartet for versjonen du kjører. Hver verdi chartet tar, står i chartets egen dokumentasjon på [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installer chartet](#installer-chartet): Én verdifil og to kommandoer.
- [Ta sikkerhetskopi av dataene dine](#ta-sikkerhetskopi-av-dataene-dine): PostgreSQL og ClickHouse, til lagring utenfor klyngen.
- [Ta vare på nøklene dine](#ta-vare-på-nøklene-dine): Det sikkerhetskopiene dine ikke kan leses uten.
- [Overvåk OneUptime utenfra](#overvåk-oneuptime-utenfra): Få vite når det stopper, fra et annet sted.
- [Feilsøking](#feilsøking): diagnose.sh, podenes logger, OneUptime-tilstand, og hva du sjekker først.
:::

## Installer chartet

Lag en `values.yaml` med domenenavnet eller IP-adressen folk skal bruke, uten `http://`, og størrelsen som skal kjøres:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` dimensjonerer hver pod og hvert volum. `small` kjører én pod av hver tjeneste, for ett team eller en prøveperiode. `medium` kjører to av hver, med autoskalering, for produksjon. Med `scale: auto` velger chartet mellom de to ut fra nodene i klyngen. [Dimensjonering](/docs/installation/sizing) sier hvor mye telemetri hver av dem beholder. Uten `scale` kjører hver tjeneste én pod med lite CPU og minne, og installasjonsnotatene sier hva det utelater. Eller la et skript lese klyngen din og skrive `values.yaml` for deg: se [Eller la configure.sh skrive den](#eller-la-configuresh-skrive-den).

Installer deretter chartet:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Det virket når** `kubectl get pods` viser hver pod som `Running` og adressen åpner OneUptime. [Selv-hosting-veiledning](/docs/installation/self-hosting-guide) fortsetter derfra: HTTPS, administratorkontoen, og e-post, SMS og anrop.

For å sjekke det fra innsiden av klyngen kjører du `helm test my-oneuptime --logs`. Den spør OneUptime hva som er galt med det, for eksempel en database det ikke når, eller en migrering som feilet, og skriver ut hvert problem med løsningen. Oppsettstegene en ny server fortsatt har åpne, som e-post og HTTPS, blir listet opp og får ikke testen til å feile.

### Eller la configure.sh skrive den

`configure.sh` leser klyngen din, stiller de samme spørsmålene som Docker Compose-installasjonsprogrammet og skriver en kommentert `values.yaml` for chartet:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

Det spør om adressen folk åpner; hvordan de når OneUptime (chartets egen lastbalanserer, din ingress-kontroller, din Gateway eller en port på hver node); hvor HTTPS slutter (ved chartets gateway med et sertifikat fra Let's Encrypt, ved din ingress-kontroller, Gateway eller proxy, eller ingen steder); størrelsen; dine egne databaser, hvis noen; og om et GitOps-verktøy installerer chartet. Hvert spørsmål foreslår svaret som passer klyngen det leste.

Det leser klyngen i `kubectl`s gjeldende kontekst med `kubectl get` og endrer ingenting der:

- nodene, for å se hvilken sky de kjører i og hva `scale: auto` ville valgt ut fra dem;
- om en `LoadBalancer`-Service får en adresse der: en skys lastbalanserere, MetalLB eller Cilium;
- ingress-klassene, Gateways og cert-managers ClusterIssuers;
- StorageClasses: når ingen er standard, sier det fra og foreslår dem som finnes;
- navnerommets Pod Security-nivå, og om klyngen er OpenShift eller GKE Autopilot;
- om KEDA eller CloudNativePG allerede kjører der;
- hva adressen slås opp til.

Verdiene det skriver angir hvordan folk når OneUptime og hvor TLS slutter med ett ord hver, `exposure` og `tls`, med en kommentar til hver innstilling. Det sjekker dem mot chartet med `helm template` og skriver deretter ut `helm upgrade --install`-kommandoen som installerer OneUptime med dem. Det spør ikke om noe passord og skriver ingen til en fil. Dine egne databaser, og et GitOps-verktøy som rendrer chartet med `helm template`, trenger Secrets, og for dem skriver det `oneuptime-secrets.sh`, med `kubectl create secret`-kommandoene som skal kjøres én gang før den første installasjonen.

For å kjøre det uten spørsmål, for eksempel i CI, sett `ONEUPTIME_HOST` og ethvert annet svar som en variabel; `bash configure.sh --help` lister dem opp:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

Det krever `kubectl` og `helm`, og bash 3.2 eller nyere, macOS sin `/bin/bash`. Uten en klynge det kan nå, skriver det verdiene ut fra svarene dine alene.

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

### Sjekk installasjonen din

Når noe ikke virker, kjører du `diagnose.sh` på en datamaskin der `kubectl` når klyngen. Den sjekker en Helm-installasjon slik doctor sjekker Docker Compose: hver pod og hvorfor en ikke starter, en oppgradering som har satt seg fast, PostgreSQL, ClickHouse og Valkey, hva OneUptime sier er galt med seg selv, adressen folk åpner og sertifikatet dens, og ingressen. Den bare leser, og den avslutter med det den fant, det verste først, hvert funn med sin løsning. Hver OneUptime serverer skriptet for sin egen utgivelse:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Den finner releasen og navnerommet dens selv; oppgi dem med `--namespace` og `--release` når den ikke klarer det. Mens OneUptime ikke svarer, laster du ned skriptet fra `https://oneuptime.com/install/diagnose`, den nyeste utgivelsens, som også sjekker tidligere utgivelser. Den avslutter med `1` når noe må rettes, og med `2` når den ikke kunne kjøre en sjekk.

### Sjekk den uten bash

På en datamaskin uten bash, Windows medregnet, sjekker [OneUptime CLI](/docs/cli/index) releasen med bare `kubectl`:

```bash
oneuptime doctor --kubernetes
```

Den finner releasen og navnerommet dens slik `diagnose.sh` gjør, og tar `--namespace`, `--release`, `--context`, `--logs` og `--json` slik den gjør. Den sjekker det som går galt først, med ID-ene `diagnose.sh` gir funnene sine og de samme avslutningskodene: hver pod og hvorfor en ikke starter, nodene, migrate-jobben til en oppgradering, volumene, autoskalering, hva chartet fant i verdiene dine, hva OneUptime sier er galt med seg selv, og adressen folk åpner, fra datamaskinen din. `diagnose.sh` sjekker i tillegg databasene fra innsiden av podene deres, ressursbruk og ingressen, og skriver støttepakken.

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

Med denne tidsplanen tas det sikkerhetskopi av PostgreSQL hver dag kl. 03:00. CloudNativePG sletter ikke gamle volum-øyeblikksbilder, så slett selv dem du ikke lenger trenger. [Katastrofegjenoppretting](/docs/installation/disaster-recovery) sier hvor mye hver metode kan miste, og hvordan du øver på en gjenoppretting.

### Fortell OneUptime om sikkerhetskopiene dine

OneUptime kan ikke se øyeblikksbildene dine med mindre de sier fra. La sikkerhetskopieringsverktøyet ditt kjøre denne kommandoen hver gang en sikkerhetskopi blir ferdig, med `failed` i stedet for `succeeded` for en som feilet:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

Kommandoen kjører i OneUptimes app-pod, som har klyngenøkkelen, og forteller OneUptime at en sikkerhetskopi ble ferdig akkurat da. Kjør den der `kubectl` når klyngen din.

Kommandoen kan også si hvor stor sikkerhetskopien var, med `--size-bytes`, og når den ble ferdig, med `--finished-at`, for eksempel `--finished-at 2026-12-04T03:00:00Z`. Uten `--finished-at` bruker OneUptime tidspunktet kommandoen kjører.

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
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

Med et hvilket som helst annet verktøy avslutter du skriptet som kjører sikkerhetskopiene dine, med kommandoen, slik at også en mislykket sikkerhetskopi sier fra:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

Hvis sikkerhetskopiene dine ikke kan kjøre kommandoen, klikker du i stedet på **Denne serveren sikkerhetskopieres** på punktet Sikkerhetskopier, og OneUptime tar deg på ordet.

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

Når prosjektet til monitoren [krever en hemmelighet ved hver forespørsel](/docs/monitor/incoming-request-monitor#krev-en-hemmelighet-ved-hver-forespørsel), eller en annen tjeneste ber om et bearer-token, angir du også den hemmeligheten. Hver forespørsel har den da med som `Authorization: Bearer`, og ingen annen adresse får den:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

Uten en hemmelighet, eller med en feil, svarer et slikt prosjekt `401`, og **OneUptime-tilstand** sier fra om det.

URL-en inneholder nøkkelen til monitoren, så chartet lagrer den i en Secret, slik det gjør med hemmeligheten, og podene til OneUptime leser begge der. Vil du bruke en egen Secret i stedet, legger du URL-en i den under nøkkelen `heartbeatUrl` og hemmeligheten, hvis det finnes en, under `heartbeatSecret`. Oppgi så bare den Secreten:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

Rett også en HTTP-monitor mot `https://<host>/status/health`. Den svarer `200` så lenge ingenting på **OneUptime-tilstand** må fikses, og `503` så lenge noe må det, eller så lenge OneUptime ikke kan si det. Den krever ingen innlogging, så den sier ikke mer enn `ok`, `degraded` eller `unknown`. `/status/database`, `/status/global-cache` og `/status/analytics-database` svarer `200` så lenge PostgreSQL, Valkey og ClickHouse gjør det.

## Feilsøking

Start med [`diagnose.sh`](#sjekk-installasjonen-din), på en datamaskin der `kubectl` når klyngen. Den sjekker podene, databasene, volumene, ingressen og adressen folk åpner, og skriver deretter ut hva OneUptime sier er galt med seg selv, hvert funn med løsningen og en lenke til veiledningen:

```bash
bash diagnose.sh
```

Admin Dashboard viser de samme funnene øverst på **OneUptime-tilstand**, og [OneUptime-tilstand](/docs/self-hosted/oneuptime-health) forklarer hvert av dem, med kommandoene som bekrefter og retter det. `helm test my-oneuptime --logs` ber OneUptime om dem fra innsiden av klyngen, uten noe å laste ned.

For også å se feilene hver av OneUptimes poder har logget den siste timen, hver linje med poden og tidspunktet, legger du til `--logs`. `--since` leser lenger tilbake, og `--component` leser podene til én komponent, for eksempel nginx sine:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

Den leser hver replika og hver container, også init-containere, og for en container som startet på nytt, kjøringen før omstarten, der loggen sier hvorfor den stoppet. Hver komponent viser de 10 siste feilene og hvor mange det var. Uten skriptet leser `kubectl` de samme loggene, siden hver pod i OneUptime har etiketten `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

Med en etikett leser `kubectl logs` bare de 10 siste linjene i hver logg med mindre `--tail=-1` sier noe annet, og stopper ved den første poden som fortsatt starter, med mindre `--ignore-errors` sier noe annet.

### Hva chartet advarer om

`helm install` og `helm upgrade` avslutter med chartets advarsler om verdiene dine: innkommende e-post som avvises, innstillinger som ikke lenger når hurtigbufferen, en ekstra vei inn utenom ingress-kontrolleren, autoskalering som ikke kan virke, og mer. De ruller forbi i en CI-logg, og Argo CD og Flux viser dem aldri. Chartet skriver dem også inn i ConfigMap-en `<release>-chart-findings`, som app-podene monterer: **OneUptime-tilstand** viser hver advarsel med løsningen, og `diagnose.sh` skriver dem ut før noe annet.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Endre verdien hver advarsel nevner, i Helm-verdiene dine og kjør `helm upgrade`, eller synkroniser applikasjonen i Argo CD: En advarsel forsvinner når chartet rendres uten den. Når **OneUptime-tilstand** sier at den ikke kunne lese dem, kjører du `helm upgrade` eller synkroniserer på nytt, så chartet skriver ConfigMap-en på nytt.

### Podene er ikke klare

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** ingen node har CPU-en eller minnet poden ber om, eller volumkravet er ikke bundet. `kubectl describe pod` sier hvilket.
- **Running, men ikke klar:** når den starter, venter hver pod for appen, workerne, telemetriskriveren og ingest til PostgreSQL svarer, så Kubernetes ikke starter den på nytt. Loggen sier hvorfor den venter, for eksempel et passord databasen avviser. Rett det linjen nevner i Helm-verdiene dine, og kjør deretter `helm upgrade`. Ingen pod venter på ClickHouse eller Valkey: Når en av dem ikke svarer, sier loggen til poden og **OneUptime Health** det. Etter en oppgradering venter de nye podene også på utgivelsens migreringer: se [Migrate-jobben feilet](#migrate-jobben-feilet).
- **CrashLoopBackOff:** loggen fra kjøringen før den siste omstarten sier hvorfor den stoppet, og `diagnose.sh` nevner containeren, hvordan den siste kjøringen endte og den første feillinjen i loggen fra den kjøringen. `OOMKilled` i `kubectl describe pod` betyr at den trenger mer minne: Øk `resources.limits.memory` i dens del av Helm-verdiene dine, og kjør deretter `helm upgrade`.
- **ImagePullBackOff:** klyngen kan ikke hente imaget. Sjekk at nodene når registeret.

Hva app-podene venter på, i loggen deres:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### Migrate-jobben feilet

Med chartets standard `migrate.hook: false` returnerer `helm upgrade` med en gang: Migrate-jobben kjører den nye utgivelsens databasemigreringer i bakgrunnen, og de nye podene venter på dem, ikke klare, mens de gamle podene fortsetter å svare. Med `migrate.hook: true` venter `helm upgrade` på jobben, og feiler når den feiler. `diagnose.sh` sier når jobben feilet, med slutten av loggen, eller har kjørt i mer enn 15 minutter. Les loggen dens:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Rett det loggen nevner, og kjør deretter migreringene på nytt, slik [Kjør migreringene på nytt](/docs/installation/upgrading#kjør-migreringene-på-nytt) viser.

### Adressen åpnes ikke, eller sertifikatet er ikke klarert

`diagnose.sh` spør adressen folk åpner, fra innsiden av klyngen og fra datamaskinen din, og sier hva den fant. Se deretter på det som står foran OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

Med din egen ingress-kontroller (`ingress.enabled`) sjekker du at Ingress-en har en adresse, og at verten er din `host`. Med cert-manager sier `kubectl describe certificate` hvorfor et sertifikat ikke ble utstedt eller fornyet. [Slå på HTTPS](/docs/installation/self-hosting-guide#slå-på-https) dekker hver måte.

### Et volum er fullt

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Øk volumets størrelse i Helm-verdiene dine, `postgresql.primary.persistence.size` eller `clickhouse.persistence.size`, og kjør deretter `helm upgrade`: Chartet utvider kravet på stedet når lagringsklassen tillater det. Automatisk opprydding, på siden **ClickHouse** i OneUptime-tilstand, hindrer at disken til ClickHouse fylles opp.

### Bakgrunnsjobber kjører ikke

`app`-podene kjører bakgrunnsjobbene, med mindre `worker.enabled` flytter dem til `my-oneuptime-worker`-poder. Så lenge ingen pod tar jobbene i en kø, venter tilkallinger og varslinger:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[Når ingen server tar køene](/docs/self-hosted/architecture#når-ingen-server-tar-køene) sier hvordan du får dem tatt igjen.

### Sanntidsoppdateringer når ikke nettleseren

Sidene oppdaterer seg selv gjennom en WebSocket til `/realtime/socket`, eller med long-polling der en WebSocket ikke kan åpnes. Chartets gateway sender begge videre, og holder long-polling-forespørslene til hver side på én app-pod. Bak din egen ingress-kontroller sjekker du at:

- Ingress-en peker på gatewayen, slik den gjør med mindre du setter `ingress.serviceName`;
- kontrolleren sender headerne `Upgrade` og `Connection` videre: ingress-nginx og Traefik gjør det som standard;
- kontrolleren holder en tilkobling åpen i mer enn ett minutt. Med `ingress.className: nginx` setter chartet tidsavbrudd på 300 sekunder. For en annen kontroller setter du lese- og sendetidsavbruddene over 60 sekunder i `ingress.annotations`, og kjører deretter `helm upgrade`.

Øverst på **OneUptime-tilstand** testes sanntidsoppdateringer fra nettleseren din, og det står hva som stoppet dem.

## Neste trinn

:::cards
- [Selv-hosting-veiledning](/docs/installation/self-hosting-guide): Fra en tom klynge til en server som varsler deg.
- [Oppgradering](/docs/installation/upgrading): Ta sikkerhetskopi før hver oppgradering.
- [Sikkerhetskopier](/docs/installation/backups): De planlagte sikkerhetskopiene i Enterprise Edition.
- [Flytt OneUptime](/docs/installation/move): Fra Docker Compose eller en annen klynge, med dataene og nøklene dine.
:::
