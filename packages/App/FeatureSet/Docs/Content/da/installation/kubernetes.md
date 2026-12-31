# Kubernetes og Helm

Kør OneUptime på din egen Kubernetes-klynge med Helm-chartet. Din OneUptime-server leverer selv denne side, så den åbner uden forbindelse til internettet og beskriver chartet til den version, du kører. Hver værdi, chartet tager, står i chartets egen dokumentation på [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installér chartet](#installér-chartet): Én værdifil og to kommandoer.
- [Tag backup af dine data](#tag-backup-af-dine-data): PostgreSQL og ClickHouse, til lager uden for klyngen.
- [Gem dine nøgler](#gem-dine-nøgler): Det, dine sikkerhedskopier ikke kan læses uden.
- [Overvåg OneUptime udefra](#overvåg-oneuptime-udefra): Hør om det, når det stopper, fra et andet sted.
- [Fejlfinding](#fejlfinding): diagnose.sh, pods'enes logs, OneUptime-tilstand, og hvad du skal tjekke først.
:::

## Installér chartet

Opret en `values.yaml` med det domænenavn eller den IP-adresse, folk skal bruge, uden `http://`, og den størrelse, der skal køre:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` bestemmer størrelsen på hver pod og hver volumen. `small` kører én pod af hver tjeneste, til ét team eller en prøveperiode. `medium` kører to af hver, med autoskalering, til produktion. Med `scale: auto` vælger chartet mellem de to ud fra klyngens noder. [Dimensionering](/docs/installation/sizing) siger, hvor meget telemetri hver af dem beholder. Uden `scale` kører hver tjeneste én pod med lidt CPU og hukommelse, og installationsnoterne siger, hvad det udelader. Eller lad et script læse din klynge og skrive `values.yaml` for dig: se [Eller lad configure.sh skrive den](#eller-lad-configuresh-skrive-den).

Installér derefter chartet:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Det virkede, når** `kubectl get pods` viser hver pod som `Running`, og adressen åbner OneUptime. [Selv-hosting-guide](/docs/installation/self-hosting-guide) fortsætter derfra: HTTPS, administratorkontoen samt e-mail, SMS og opkald.

For at tjekke det inde fra klyngen skal du køre `helm test my-oneuptime --logs`. Den spørger OneUptime, hvad der er galt med det, fx en database, det ikke kan nå, eller en migrering, der fejlede, og udskriver hvert problem med dets løsning. De opsætningstrin, en ny server stadig har åbne, såsom e-mail og HTTPS, bliver vist og får ikke testen til at fejle.

### Eller lad configure.sh skrive den

`configure.sh` læser din klynge, stiller de samme spørgsmål som Docker Compose-installationsprogrammet og skriver en kommenteret `values.yaml` til chartet:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

Det spørger om den adresse, folk åbner; hvordan de når OneUptime (chartets egen load balancer, din ingress-controller, din Gateway eller en port på hver node); hvor HTTPS slutter (ved chartets gateway med et certifikat fra Let's Encrypt, ved din ingress-controller, Gateway eller proxy, eller intetsteds); størrelsen; dine egne databaser, hvis nogen; og om et GitOps-værktøj installerer chartet. Hvert spørgsmål foreslår det svar, der passer til den klynge, det læste.

Det læser klyngen i `kubectl`s aktuelle kontekst med `kubectl get` og ændrer intet der:

- noderne, for at se hvilken sky de kører i, og hvad `scale: auto` ville vælge ud fra dem;
- om en `LoadBalancer`-Service får en adresse der: en skys load balancers, MetalLB eller Cilium;
- ingress-klasserne, Gateways og cert-managers ClusterIssuers;
- StorageClasses: når ingen er standard, siger det det og foreslår dem, der findes;
- namespacets Pod Security-niveau, og om klyngen er OpenShift eller GKE Autopilot;
- om KEDA eller CloudNativePG allerede kører der;
- hvad adressen opslår til.

De værdier, det skriver, angiver hvordan folk når OneUptime, og hvor TLS slutter, med ét ord hver, `exposure` og `tls`, med en kommentar til hver indstilling. Det tjekker dem mod chartet med `helm template` og udskriver derefter den `helm upgrade --install`-kommando, der installerer OneUptime med dem. Det spørger ikke om nogen adgangskode og skriver ingen til en fil. Dine egne databaser og et GitOps-værktøj, der gengiver chartet med `helm template`, kræver Secrets, og til dem skriver det `oneuptime-secrets.sh` med de `kubectl create secret`-kommandoer, der skal køres én gang før den første installation.

For at køre det uden spørgsmål, fx i CI, skal du sætte `ONEUPTIME_HOST` og ethvert andet svar som en variabel; `bash configure.sh --help` viser dem:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

Det kræver `kubectl` og `helm` samt bash 3.2 eller nyere, macOS' `/bin/bash`. Uden en klynge, det kan nå, skriver det værdierne ud fra dine svar alene.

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

### Tjek din installation

Når noget ikke virker, skal du køre `diagnose.sh` på en computer, hvis `kubectl` når klyngen. Det tjekker en Helm-installation, som doctor tjekker Docker Compose: hver pod, og hvorfor en ikke starter, en opgradering, der sidder fast, PostgreSQL, ClickHouse og Valkey, hvad OneUptime selv siger er galt, den adresse, folk åbner, og dens certifikat, samt ingressen. Det læser kun, og det slutter med det, det fandt, det værste først, hvert med sin løsning. Hver OneUptime leverer scriptet til sin egen udgivelse:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Det finder selv releasen og dens namespace; angiv dem med `--namespace` og `--release`, når det ikke kan. Så længe OneUptime ikke svarer, kan du hente scriptet fra `https://oneuptime.com/install/diagnose`, den seneste udgivelses, som også tjekker tidligere udgivelser. Det afslutter med `1`, når noget skal rettes, og med `2`, når det ikke kunne køre et tjek.

### Tjek den uden bash

På en computer uden bash, Windows medregnet, tjekker [OneUptime CLI](/docs/cli/index) releasen med `kubectl` alene:

```bash
oneuptime doctor --kubernetes
```

Den finder releasen og dens namespace, som `diagnose.sh` gør, og tager `--namespace`, `--release`, `--context`, `--logs` og `--json` ligesom det. Den tjekker det, der går galt først, med de id'er, `diagnose.sh` giver sine fund, og de samme exitkoder: hver pod, og hvorfor en ikke starter, noderne, migreringsjobbet i en opgradering, volumerne, autoskalering, hvad chartet fandt i dine values, hvad OneUptime selv siger er galt, og den adresse, folk åbner, fra din computer. `diagnose.sh` tjekker også databaserne inde fra deres pods, ressourceforbrug og ingressen og skriver supportpakken.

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

Med denne tidsplan tages der backup af PostgreSQL hver dag kl. 03:00. CloudNativePG sletter ikke gamle volume-snapshots, så slet selv dem, du ikke længere har brug for. [Nødgendannelse](/docs/installation/disaster-recovery) siger, hvor meget hver metode kan miste, og hvordan du øver en gendannelse.

### Fortæl OneUptime om dine sikkerhedskopier

OneUptime kan ikke se dine snapshots, medmindre de fortæller det. Lad dit backupværktøj køre denne kommando, hver gang en backup bliver færdig, med `failed` i stedet for `succeeded` for en, der fejlede:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

Kommandoen kører i OneUptimes app-pod, som har klyngenøglen, og fortæller OneUptime, at en backup blev færdig lige da. Kør den, hvor end `kubectl` når din klynge.

Kommandoen kan også sige, hvor stor backuppen var, med `--size-bytes`, og hvornår den blev færdig, med `--finished-at`, f.eks. `--finished-at 2026-12-04T03:00:00Z`. Uden `--finished-at` bruger OneUptime det tidspunkt, kommandoen kører.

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
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

Med ethvert andet værktøj afslutter du det script, der kører dine backups, med kommandoen, så en backup, der fejler, også siger det:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

Kan dine backups ikke køre kommandoen, så klik i stedet på **Denne server bliver taget backup af** på punktet Sikkerhedskopier, og OneUptime tager dit ord for det.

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

Når monitorens projekt [kræver en hemmelighed ved hver anmodning](/docs/monitor/incoming-request-monitor#kræv-en-hemmelighed-ved-hver-anmodning), eller en anden tjeneste beder om et bearer-token, skal du også angive den hemmelighed. Hver anmodning har den så med som `Authorization: Bearer`, og ingen anden adresse får den tilsendt:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

Uden en hemmelighed, eller med en forkert, svarer et sådant projekt `401`, og **OneUptime-tilstand** siger det.

URL'en indeholder monitorens nøgle, så chartet gemmer den i en Secret, ligesom hemmeligheden, og OneUptimes pods læser begge dér. Vil du i stedet bruge en Secret af din egen, så læg URL'en i den under nøglen `heartbeatUrl` og hemmeligheden, hvis der er en, under `heartbeatSecret`. Angiv så kun den Secret:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

Ret også en HTTP-monitor mod `https://<host>/status/health`. Den svarer `200`, så længe intet på **OneUptime-tilstand** skal rettes, og `503`, så længe noget skal, eller så længe OneUptime ikke kan afgøre det. Den kræver ingen login, så den siger ikke mere end `ok`, `degraded` eller `unknown`. `/status/database`, `/status/global-cache` og `/status/analytics-database` svarer `200`, så længe PostgreSQL, Valkey og ClickHouse gør.

## Fejlfinding

Start med [`diagnose.sh`](#tjek-din-installation) på en computer, hvis `kubectl` når klyngen. Det tjekker pods, databaserne, volumenerne, ingressen og den adresse, folk åbner, og udskriver derefter, hvad OneUptime selv siger er galt, hvert med sin løsning og et link til sin vejledning:

```bash
bash diagnose.sh
```

Admin Dashboard viser de samme fund øverst på **OneUptime-tilstand**, og [OneUptime-tilstand](/docs/self-hosted/oneuptime-health) forklarer hvert enkelt med de kommandoer, der bekræfter og retter det. `helm test my-oneuptime --logs` spørger OneUptime om dem inde fra klyngen, uden at noget skal hentes.

For også at se de fejl, hver af OneUptimes pods har logget i den seneste time, hver linje med sin pod og sit tidspunkt, skal du tilføje `--logs`. `--since` læser længere tilbage, og `--component` læser én komponents pods, f.eks. nginx':

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

Det læser hver replika og hver container, også init-containere, og for en container, der er genstartet, kørslen før genstarten, hvis log siger, hvorfor den stoppede. Hver komponent viser sine seneste 10 fejl, og hvor mange der var. Uden scriptet læser `kubectl` de samme logs, da hver pod i OneUptime har labelen `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

Med en label læser `kubectl logs` kun de sidste 10 linjer af hver log, medmindre `--tail=-1` siger andet, og stopper ved den første pod, der stadig starter, medmindre `--ignore-errors` siger andet.

### Hvad chartet advarer om

`helm install` og `helm upgrade` slutter med chartets advarsler om dine værdier: indgående e-mail, der bliver afvist, indstillinger, der ikke længere når cachen, en ekstra vej ind uden om din ingress-controller, autoskalering, der ikke kan virke, og mere. De ruller forbi i en CI-log, og Argo CD og Flux viser dem aldrig. Chartet skriver dem også ind i ConfigMap'en `<release>-chart-findings`, som app-pods'ene monterer: **OneUptime-tilstand** viser hver advarsel med sin løsning, og `diagnose.sh` udskriver dem før alt andet.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Ret den værdi, hver advarsel nævner, i dine Helm-værdier, og kør `helm upgrade`, eller synkroniser applikationen i Argo CD: en advarsel er væk, så snart chartet renderes uden den. Når **OneUptime-tilstand** siger, at den ikke kunne læse dem, skal du køre `helm upgrade` eller synkronisere igen, så chartet skriver ConfigMap'en igen.

### Pods er ikke klar

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** ingen node har den CPU eller hukommelse, pod'en beder om, eller dens volume claim er ikke bundet. `kubectl describe pod` siger hvilken.
- **Running, men ikke klar:** når den starter, venter hver pod i appen, workerne, telemetriskriveren og ingest, til PostgreSQL svarer, så Kubernetes ikke genstarter den. Dens log siger, hvorfor den venter, f.eks. en adgangskode, databasen afviser. Ret det, linjen nævner, i dine Helm-værdier, og kør derefter `helm upgrade`. Ingen pod venter på ClickHouse eller Valkey: når en af dem ikke svarer, siger podens log og **OneUptime Health** det. Efter en opgradering venter de nye pods også på udgivelsens migreringer: se [Migrate-jobbet fejlede](#migrate-jobbet-fejlede).
- **CrashLoopBackOff:** loggen fra kørslen før den seneste genstart siger, hvorfor den stoppede, og `diagnose.sh` nævner containeren, hvordan dens seneste kørsel endte, og den første fejllinje i den kørsels log. `OOMKilled` i `kubectl describe pod` betyder, at den skal have mere hukommelse: hæv `resources.limits.memory` i dens afsnit af dine Helm-værdier, og kør derefter `helm upgrade`.
- **ImagePullBackOff:** klyngen kan ikke hente imaget. Tjek, at dens noder når registryet.

Hvad appens pods venter på, i deres log:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### Migrate-jobbet fejlede

Med chartets standard, `migrate.hook: false`, returnerer `helm upgrade` med det samme: migrate-jobbet anvender den nye udgivelses databasemigreringer i baggrunden, og de nye pods venter på dem, ikke klar, mens de gamle pods bliver ved med at svare. Med `migrate.hook: true` venter `helm upgrade` på jobbet og fejler, når det fejler. `diagnose.sh` siger, når jobbet er fejlet, med slutningen af dets log, eller har kørt i mere end 15 minutter. Læs dets log:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Ret det, loggen nævner, og kør derefter migreringerne igen, som [Kør migreringerne igen](/docs/installation/upgrading#kør-migreringerne-igen) viser.

### Adressen åbner ikke, eller dens certifikat er ikke betroet

`diagnose.sh` spørger den adresse, folk åbner, inde fra klyngen og fra din computer, og siger, hvad det fandt. Se derefter på det, der står foran OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

Med din egen ingress-controller (`ingress.enabled`) skal du tjekke, at Ingress'en har en adresse, og at dens host er din `host`. Med cert-manager siger `kubectl describe certificate`, hvorfor et certifikat ikke blev udstedt eller fornyet. [Slå HTTPS til](/docs/installation/self-hosting-guide#slå-https-til) gennemgår hver måde.

### En volumen er fuld

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Hæv volumenens størrelse i dine Helm-værdier, `postgresql.primary.persistence.size` eller `clickhouse.persistence.size`, og kør derefter `helm upgrade`: chartet gør claimet større på stedet, når dets storage class tillader det. Automatisk oprydning på siden **ClickHouse** i OneUptime-tilstand forhindrer, at ClickHouses disk bliver fuld.

### Baggrundsjob kører ikke

`app`-pods'ene kører baggrundsjobbene, medmindre `worker.enabled` flytter dem til `my-oneuptime-worker`-pods. Så længe ingen pod tager en køs job, venter tilkald og notifikationer:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[Når ingen server behandler køerne](/docs/self-hosted/architecture#når-ingen-server-behandler-køerne) siger, hvordan du får dem taget igen.

### Liveopdateringer når ikke frem til browseren

Sider opdaterer sig selv gennem en WebSocket til `/realtime/socket` eller ved long-polling, hvor en WebSocket ikke kan åbne. Chartets gateway sender begge videre og holder hver sides long-polling-anmodninger på én app-pod. Bag din egen ingress-controller skal du tjekke, at:

- Ingress'en peger på gatewayen, som den gør, medmindre du sætter `ingress.serviceName`;
- controlleren sender headerne `Upgrade` og `Connection` videre: det gør ingress-nginx og Traefik som standard;
- controlleren holder en forbindelse åben i mere end et minut. Med `ingress.className: nginx` sætter chartet timeouts på 300 sekunder. For en anden controller skal du sætte dens læse- og sende-timeouts over 60 sekunder i `ingress.annotations` og derefter køre `helm upgrade`.

Øverst på **OneUptime-tilstand** testes liveopdateringer fra din browser, og der står, hvad der stoppede dem.

## Næste trin

:::cards
- [Selv-hosting-guide](/docs/installation/self-hosting-guide): Fra en tom klynge til en server, der tilkalder dig.
- [Opgradering](/docs/installation/upgrading): Tag backup før hver opgradering.
- [Sikkerhedskopier](/docs/installation/backups): Enterprise Editions planlagte sikkerhedskopier.
- [Flyt OneUptime](/docs/installation/move): Fra Docker Compose eller en anden klynge, med dine data og dine nøgler.
:::
