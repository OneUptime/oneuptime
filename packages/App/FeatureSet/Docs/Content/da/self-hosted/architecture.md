# Arkitektur

En selvhostet OneUptime-installation er en håndfuld containere: én ingress, som hver forespørgsel kommer ind gennem, ét app-image, der gør arbejdet, sonder, der kører dine monitorers tjek, og datalagrene. Denne side viser, hvordan de hænger sammen, hvad hver enkelt gør, og hvilke forbindelser der krydser dit netværk.

```mermaid title="En selvhostet OneUptime-installation"
flowchart TB
    People["Personer<br/>og browsere"]
    Senders["Telemetriafsendere:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agenter"]
    Targets["Det, du overvåger:<br/>internt og<br/>offentligt"]
    subgraph Install["Dit netværk"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["App<br/>dashboards,<br/>statussider,<br/>API, ingest,<br/>baggrundsjob"]
        Runner["Global Runner"]
        Probe["Sonder"]
        subgraph Data["Datalagre"]
            direction LR
            Postgres[("PostgreSQL<br/>konfiguration,<br/>tilstand og køer")]
            ClickHouse[("ClickHouse<br/>logs, metrikker,<br/>traces")]
            Valkey[("Valkey<br/>(valgfri)<br/>cache, tællere<br/>og låse")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"tage job,<br/>sende resultater"| App
    Probe -->|"hente arbejde,<br/>sende resultater"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Det viser dette

- Personer når OneUptime gennem **ingress**, som afslutter TLS og sender hver forespørgsel videre til appen: Dashboardet, statussiderne, API'et og hvert ingest-endpoint, som telemetri sendes til.
- **Appen** holder sin tilstand og køerne til sine baggrundsjob i PostgreSQL og telemetri i ClickHouse. Dens cache, tællere og låse er i Valkey (den BSD-licenserede fork af Redis 7.2), hvor en kører, og den bærer også liveopdateringerne. Helm-chartet kører en. Docker Compose gør det kun, hvis du slår den til, og ellers holder appen dem selv.
- **Sonder** kan køre inde i din klynge (anbefalet) og/eller andre steder på dit netværk. De kan overvåge:
  - Interne/private tjenester bag din firewall.
  - Eksterne/offentlige ressourcer på internettet.
- Sonderesultater sendes til appen, sættes i kø i PostgreSQL og behandles af baggrundsjobbene ind i dine datalagre. En sonde andre steder på dit netværk når appen gennem ingress, på din OneUptime-URL.
- Telemetri (metrikker, traces, logs og mere) modtages af den samme app og gemmes i ClickHouse.

> [!NOTE]
> Hvis du bruger ekstern PostgreSQL, Valkey (eller Redis) eller ClickHouse i stedet for de medfølgende, forbinder appen sig i stedet til dine eksterne endpoints. Det logiske flow forbliver det samme.

## Komponenterne

| Komponent | Docker Compose-tjeneste | Helm-chart | Hvad den gør |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Afslutter TLS, betjener dit værtsnavn og dine statussiders domæner og sender hver forespørgsel videre til appen. |
| App | `app` | `app` | Dashboardet, statussiderne, API- og ingest-endpoints og, medmindre du skiller dem ud, baggrundsjobbene. |
| Worker | En del af `app` | `worker` (slået fra som standard) | Baggrundsjobbene i deres egne pods, så tung købehandling aldrig konkurrerer med API-forespørgsler. |
| Critical worker | En del af `app` | `criticalWorker` (slået til fra skaleringsprofilen medium og op) | Vagttilkald og eskaleringer, sondernes resultater, telemetrimonitorernes evalueringer og nye hændelsers opfølgninger i deres egne pods, så en strøm af telemetri ikke kan sinke dem. |
| Telemetry writer | En del af `app` | `telemetryWriter` (slået fra som standard) | Et lag af fast størrelse, der udfører hver ClickHouse-indsættelse, så indsættelserne holdes begrænsede, uanset hvor langt workerne skalerer. |
| Probe | `probe-1` | `probes` | Kører monitortjek og sender resultaterne tilbage. Hver medfølgende sonde er en global sonde, som alle projekter kan bruge. |
| Browser runner | `browser-runner` | `browserRunner` for hver af `probes` | De browsere, en sonde kører sine syntetiske monitorer i, ved siden af sonden. Kun den sonde når den. |
| Global Runner | `global-runner` | `globalRunner` | En [global Runner](/docs/runbooks/agents#globale-runnere): den kører JavaScript-trinnene i alle projekter, der ikke vælger deres egen Runner, hvert i en sandkasse, der kun når internettet, og OneUptime AI's koderettelser i hvert koderepositorie, der ikke vælger nogen. Den har sin egen nøgle og intet andet fra serveren. Bash-, SSH- og kubectl-trin kører på [Runnere](/docs/runbooks/agents), som du installerer der, hvor de skal køre. |
| PostgreSQL | `postgres` | `postgresql` eller `postgresOperator.cnpg` | Projekter, monitorer, hændelser, brugere og alle andre indstillinger og tilstande. Baggrundsjobbenes køer. |
| ClickHouse | `clickhouse` | `clickhouse` eller `clickhouseOperator.altinity` | Logs, metrikker, traces, undtagelser, profiler og monitorlogs. |
| Valkey | `valkey` | `valkey`, slået fra som standard | Cachen, tællere, låse og kortlivet tilstand som ventende push-kvitteringer, hvor en kører. Mere end én replika af appen kræver den. |
| ClamAV | `clamav` | `clamav` (slået fra som standard) | Scanner de filer, folk sender, for malware, før de gemmes. Den kører kun, når du slår den til: `COMPOSE_PROFILES=clamav` med Docker Compose, `clamav.enabled` med Helm. |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway` (slået fra som standard) | Foretager OneUptimes telefonopkald gennem dit eget SIP-telefonsystem, med talen lavet på serveren, for en installation, der ikke kan nå en telefoniudbyder (se [Air-gapped SMS og opkald](/docs/self-hosted/air-gapped-sms-and-calls)). Den kører kun, når du slår den til: `COMPOSE_PROFILES=sip-voice-gateway` med Docker Compose, `sipVoiceGateway.enabled` med Helm. |

Alle appens roller er det samme image: Docker Compose kører dem i én `app`-container, og Helm-chartet kan køre workeren og telemetry writer som deres egne deployments. Hvordan du dimensionerer hvert lag, står i [Dimensionering og kapacitetsplanlægning](/docs/installation/sizing).

## Baggrundsjobbene

Det meste af det, OneUptime gør af sig selv, kører som baggrundsjob gennem køer i PostgreSQL: vagttilkald og eskaleringer, heartbeat-tjek, notifikationer til abonnenter, sonderesultater, arbejdsgange, runbooks og de advarsler, OneUptime sender sine masteradministratorer om sig selv.

En server behandler køerne, medmindre den kører med `DISABLE_QUEUE_WORKERS=true`:

- **Docker Compose:** `app`-containeren behandler dem. Med profilen `worker` fra `docker-compose.scale.yml` skal du sætte `DISABLE_QUEUE_WORKERS=true`, så behandler `worker`-containerne dem i stedet.
- **Kubernetes:** `app`-pods behandler dem. Med `worker.enabled` sætter chartet `DISABLE_QUEUE_WORKERS=true` på `app`-pods, og `<release>-worker`-pods behandler dem i stedet.

`WORKER_QUEUES` nævner de køer, en server tager job fra, så de job, der tilkalder folk, kører adskilt fra den store mængde telemetri. Fra skaleringsprofilen medium og op kører chartet `<release>-critical-worker`-pods, som alene tager vagttilkald og eskaleringer, sondernes resultater, telemetrimonitorernes evalueringer og nye hændelsers opfølgninger (`WORKER_QUEUES=critical`), og `app`- og `worker`-pods overlader de køer til dem (`WORKER_QUEUES=-critical`): en strøm af telemetri kan så ikke sinke tilkald. Med Docker Compose gør profilen `critical-worker` fra `docker-compose.scale.yml` det samme.

På Enterprise Edition viser **Admin Dashboard > OneUptime-tilstand > Baggrundskøer**, hvor mange workers der tager hver køs job, og hvilken udgivelse hver kører.

### Når ingen server behandler køerne

Når ingen server tager job fra en kø, venter dens job, og intet kører, men køen ser rolig ud: af hvert planlagt job venter der kun én kørsel, den næste, så næsten intet tæller som ventende. Toppen af **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` nævner sådanne køer, som noget, der skal rettes, når vagttilkald eller notifikationer er blandt dem. De siger også, når en køs planlagte job er mere end fem minutter forsinkede, selv om en worker er forbundet, og når OneUptimes egne tjek, som sender masteradministratorer deres advarsler og kapacitets-e-mails, ikke har kørt i 15 minutter.

Sådan får du en server til at behandle køerne igen:

- **Docker Compose:** sæt `DISABLE_QUEUE_WORKERS=false` i `config.env`, så `app`-containeren behandler dem. Eller behold `worker`-containerne: sæt `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` og `COMPOSE_PROFILES=worker` i `config.env`, så `npm start` og `npm run update` beholder dem. Kør derefter `npm start`. Hvis `worker`-containerne kører, kan du læse deres log med `npm run logs -- worker`.
- **Kubernetes:** se, hvorfor worker-pods ikke tager nogen job:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Pods, der bliver ved med at genstarte, mangler ofte hukommelse: hæv `worker.resources`, og kør derefter `helm upgrade`.

Når køerne er dem, `WORKER_QUEUES=-critical` overlader til de kritiske workers (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` og `RecordCreatedFollowUp`), nævner rettelsen i stedet de kritiske workers. Med Docker Compose skal du tjekke, at `COMPOSE_PROFILES` nævner `critical-worker`, køre `npm start` og læse deres log med `npm run logs -- critical-worker`: de køers job siger der, hvorfor de fejler. Med Kubernetes ser du på samme måde, hvorfor `<release>-critical-worker`-pods ikke tager nogen job, og i deres log, hvorfor de køers job fejler; hæv `criticalWorker.resources` for pods, der bliver ved med at genstarte. Når de kritiske workers sakker bagud, nævner OneUptime-tilstand `CRITICAL_WORKER_REPLICAS` med Docker Compose og `criticalWorker.keda.maxReplicas` eller `criticalWorker.replicaCount` med Kubernetes.

OneUptime tæller workerne i PostgreSQL, hvor hver af dem hvert 30. sekund melder, at den tager job fra en kø. Når det ikke kan læses, siger OneUptime det i stedet for at kalde køerne sunde: toppen af **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` nævner **Kø-workers** som et tjek, der ikke kunne køre, og siden Baggrundskøer viser deres workers som ukendte.

### Når et planlagt job stopper eller bliver ved med at fejle

OneUptime kører omkring 240 planlagte job på disse køer: vagteskaleringer, heartbeat-tjek, opbevaring, fornyelse af certifikater og, på Enterprise Edition, backups. Hver kørsel registrerer i PostgreSQL, hvornår den startede, hvor længe den tog, og hvordan den endte, uanset om du sender OneUptimes egen telemetri nogen steder hen. **Admin Dashboard > OneUptime-tilstand > Planlagte job** viser hvert job, på alle udgaver, med dets tidsplan, dets seneste kørsel, hvordan den endte, og hvor mange kørsler i træk der fejlede.

Toppen af **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` nævner:

- et job, der ikke er startet i tre af sine intervaller: dets næste kørsel er måske ikke sat i kø. Et job på en kø, som ingen server behandler, overlades til den køs fund ovenfor.
- et job, hvis seneste tre kørsler fejlede eller løb tør for tid, med dets seneste fejl. En kørsel, der fejler, køres ikke igen: jobbets næste planlagte kørsel er det nye forsøg.
- et job, hvis seneste tre kørsler blev sprunget over, fordi den forrige kørsel stadig var i gang: en kørsel tager længere tid, end jobbets tidsplan tillader, så jobbet kører sjældnere, end tidsplanen siger.

Et job, der ikke er startet eller bliver ved med at fejle, er noget, der skal rettes, når det er et vagt-, eskalerings- eller heartbeat-job, og ellers værd at se på. Et job, der springes over, er værd at se på. Om et job, som dets dispatcher kun kører, når der er arbejde, f.eks. et job, der underretter ejere, siges det aldrig, at det ikke kører: det siges om dets dispatcher. På en ny installation nævnes et job uden registreret kørsel ikke, før tre af dets intervaller er gået.

Et job, der stoppede, kører igen, når dets næste kørsel er sat i kø: hver server, der behandler køerne, sætter den næste kørsel af hvert job i kø, når den starter, og sætter en kørsel, der er forsvundet, i kø igen inden for få sekunder efter dens tid. Den logger hver kørsel, den ikke kunne sætte i kø, som en fejl med `Could not queue the run of`. For at se, hvorfor et job fejler, skal du læse de servers log for jobbets navn:

- **Docker Compose:** `npm run logs -- app`, eller `npm run logs -- worker`, når `worker`-containerne behandler køerne.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, eller `kubectl logs deploy/<release>-worker`, når `worker.enabled` er sat.

### Når baggrundsjob bliver ved med at fejle

Hvert baggrundsjob, der fejler for altid, efter sit sidste forsøg, gemmes i PostgreSQL efter sin kø, med sine data, sin seneste fejl og de sidste linjer, det loggede, begge dele uden hemmeligheder. En kø beholder sine seneste 100 fejlede job, `MonitorIngest` og `TelemetryMonitorEvaluation` deres seneste 50, og auditloggen flere, som beskrevet nedenfor. En kørsel, der stopper ved sin tidsgrænse og vender tilbage inden for sin frist, er ikke en fejl.

**Admin Dashboard > OneUptime-tilstand > Baggrundskøer** viser, på alle udgaver, de baggrundsjob, der fejlede inden for den seneste time: hvor mange gange hvert fejlede i de seneste 15 minutter og i timen, hvornår det fejlede første og seneste gang, og hvorfor det sidst fejlede. Kun de fejlede job, køen beholder, tælles. Når 10 eller flere job fra én kø fejlede inden for de seneste 15 minutter, nævner toppen af **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` den kø, det job, der fejlede sidst, og dets fejl, som værd at se på. På Enterprise Edition viser **Admin Dashboard > OneUptime-tilstand > Baggrundskøer** den kø som fejlende, og en kø med færre fejl inden for den seneste time med hvor mange. De fejlede job, en kø beholder, uanset hvor gamle, gør den ikke længere rød.

For at se, hvorfor jobbene fejler, skal du læse den fejl, listen viser, og derefter loggen for de servere, der behandler køerne, med kommandoerne ovenfor: hver fejl logges som `Queue job failed` med jobbets navn. Ret det, fejlen nævner, ofte en mailserver, en webhook eller en anden tjeneste, der afviser OneUptime. Når jobbene holder op med at fejle, falder tallene, efterhånden som timen går.

Når du har rettet det, så kør de fejlede job igen. Hvert job på listen har **Prøv igen**, som kører hvert af dets fejlede job én gang til, og **Kasser**, som fjerner dem med deres data, når du bekræfter. Begge virker på hvert fejlet job af det, som køen beholder, uanset hvor gammelt. På Enterprise Edition viser **Vis fejl** ud for en kø på **Baggrundskøer** dens fejlede job med **Prøv alle igen** og **Kassér alle**. Kun en masteradministrator kan bruge dem, og **Admin Dashboard > OneUptime-tilstand > Tilstandslog** registrerer hver brug: hvem, hvilken kø og hvilket job, og hvor mange job. Du har ikke længere brug for kø-dashboardet (`ENABLE_QUEUE_DASHBOARD`) til dette.

### Når auditlogposter ikke kunne gemmes

En worker gemmer hver auditlogpost i ClickHouse. Når ClickHouse afviser indsættelsen, prøves det job, der indeholder posten, igen i omkring et døgn. Et job, der stadig fejler, beholdes sammen med auditloggens fejlede job, de seneste 10.000 af dem, uanset hvor gamle: genstarter, deploys og nye workers fjerner dem ikke længere. Dets poster gemmes ingen andre steder.

Så længe auditloggen beholder nogen, siger toppen af **OneUptime-tilstand** og `npm run doctor` det, med mindst hvor mange poster: hvert job indeholder én post eller flere. Når ClickHouse igen tager imod indsættelser, f.eks. når dens disk har plads, så vælg **Prøv igen** under det fund på den første side af **OneUptime-tilstand**. Hvert job kører én gang til, og dets poster vises i auditloggen, når en worker gemmer dem, med tidspunktet for, hvornår de gemmes. På Enterprise Edition gør **Prøv alle igen** i fejlene for køen `AuditLogWrite` på **Baggrundskøer** det samme. **Kasser** fjerner posterne for altid. Kun en masteradministrator kan gøre det ene eller det andet, og **Admin Dashboard > OneUptime-tilstand > Tilstandslog** registrerer hver brug.

### Når en proces bliver ved med at genstarte

Hver OneUptime-serverproces (appen og, hvor de kører for sig, worker, ingest og telemetry writer) rapporterer til Valkey hvert 10. sekund: sin version, sin hukommelse og hvor længe dens event loop var blokeret. **Admin Dashboard > OneUptime-tilstand > Processer** viser dem, på alle udgaver, med hvordan hver kørsel i de seneste 24 timer endte: stoppet, endt uden en ren nedlukning, crashet eller ikke startet, med første linje af dens fejl. En mislykket start bliver stående på listen i et døgn, så du stadig kan læse hvorfor, efter at du har rettet det.

Toppen af **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` siger, når:

- en container eller pod genstartede 3 gange eller mere inden for en time efter kørsler, der endte uden en ren nedlukning, crashede eller ikke kunne starte. Fra 10 gange er det noget, der skal rettes. En rullende opgradering, en udskalering og `docker compose restart` tælles ikke med: de stopper hver proces rent eller starter nye pods;
- en proces brugte mere end 90 % af sin containers hukommelsesgrænse i hver af sine seneste tre rapporter, eller, fra en ældre udgivelse, som kører Node.js, mere end 90 % af sin heap;
- en proces' event loop var blokeret i et sekund eller mere i hver af sine seneste tre rapporter;
- ingen proces med en rolle har rapporteret i et stykke tid, og de seneste stoppede ikke rent.

En kørsel, der endte uden en ren nedlukning, blev dræbt: oftest fordi den løb tør for hukommelse, nogle gange på grund af et mislykket sundhedstjek eller en tabt node. Når den sidst brugte 90 % eller mere af sin hukommelse, siger OneUptime, at den sandsynligvis løb tør. Sådan giver du en proces mere hukommelse:

- **Docker Compose:** OneUptimes containere har ingen hukommelsesgrænse, så giv serveren mere hukommelse. På en lille server kan du i stedet slå lav-RAM-profilen til: sæt `ONEUPTIME_COMPOSE_OVERLAY=low-ram` og `SERVER_PRODUCTS=monitoring-and-status-pages` i `config.env`, og kør derefter `npm start`. Med den profil har hver container en hukommelsesgrænse: hæv appens ved at sætte `mem_limit` under `app` i `docker-compose.override.yml`, og kør derefter `npm start`. Læs, hvad en container loggede, før den stoppede, med `docker compose logs app`.
- **Kubernetes:** hæv `app.resources.limits.memory` i dine values (det samme under `worker`, `telemetryWriter` eller `ingest` for de pods), og kør derefter `helm upgrade`. Læs, hvad en pod loggede før sin seneste genstart, med `kubectl logs --previous <pod>`.

Når Valkey er nede, kan siden ikke vise processerne, og OneUptime-tilstand viser dem blandt de tjek, den ikke kunne køre.

### Når dele af OneUptime kører forskellige udgivelser eller indstillinger

Efter en opgradering bliver en del af OneUptime, der ikke fulgte med, ved med at køre den gamle udgivelse: en ny pod, der ikke kan hente sit image, lader den gamle blive ved med at betjene, en worker, der er låst til et ældre tag, en container, der ikke blev genskabt, en global sonde eller Runner, du selv startede. **Admin Dashboard > OneUptime-tilstand > Versioner** viser, på alle udgaver, denne servers udgivelse, build og udgave, hver serverproces, hver global sonde og dens replikaer, hver global Runner og den version, PostgreSQL, ClickHouse og Valkey hver rapporterer. En del på en anden udgivelse end serveren er markeret med, hvordan den opdateres.

**Admin Dashboard > OneUptime-tilstand > Globale sonder** viser de globale sonder og globale Runnere samlet, på alle udgaver: om hver er forbundet, dens udgivelse sammenlignet med serverens, og hvornår den sidst blev set. En global sondes række siger også, når den er bagud, hvor mange af dens replikaer der rapporterer, hvor mange af dem der har problemer, hvor travlt de har, hvor mange resultater de har droppet, og hvilken autoscaler der kører dem. De fund i OneUptime-tilstand, der nævner en sonde eller en Runner, står på dens række, og hvert åbner oversigten, hvor rettelsen står. Så længe Runbooks og Code begge er slået fra, kører intet arbejde på en Runner, så ingen vises.

**Admin Dashboard > OneUptime-tilstand > Globale sonder** viser, på alle udgaver, under **Sondereplikaer** hver replika af hver forbundet sonde, der har rapporteret inden for de seneste 5 minutter, med hvad den rapporterede: dens udgivelse, hvornår den sidst rapporterede, hvad der er galt med den, og siden hvornår den har kørt, hvor mange tjek, syntetiske browsertjek og polls af netværksenheder den kører ad gangen ud af hvor mange den må, de resultater, der venter på at blive sendt, og dem, den har droppet, siden den startede, dens længste stop, dens hukommelse, og om den kan pinge og køre en browser. Det tal, et fund i OneUptime-tilstand handler om, er markeret: med rødt, hvor resultater eller tjek gik tabt, ellers med gult. OneUptime-tilstand læser først replikaerne af hver forbundet global sonde og derefter dem af de egne sonder, der rapporterede sidst, op til 200 sonder i alt, så en global sondes fund aldrig udelades, hvor mange egne sonder der end er forbundet.

Hver serverproces rapporterer også, hvad den læser af sine egne indstillinger. Toppen af **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` siger, når:

- serverprocesser har kørt forskellige versioner side om side i mere end 10 minutter, med navnene på rollerne og værterne på hver version. En rullende opgradering udskifter sine pods inden for få minutter og rapporteres ikke;
- en indstilling, som alle processer skal dele, er forskellig mellem dem i mere end 10 minutter: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` og `HTTP_PROTOCOL`, og `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` mellem app-, ingest- og worker-processerne. Fundet nævner indstillingen og processerne på hver side, aldrig en værdi. Hver proces sammenligner et nøglebaseret fingeraftryk, aldrig værdien eller en almindelig hash af den, og fingeraftrykkene forlader aldrig serveren;
- `NODE_TLS_REJECT_UNAUTHORIZED=0` eller en medleveret `ENCRYPTION_SECRET` er sat i nogle processer og ikke i andre, med deres navne, uanset hvilken proces der svarer;
- en indstilling har en ugyldig værdi i en proces, med navnene på de roller, der i stedet bruger dens standardværdi, f.eks. `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- en forbundet global sonde kører en udgivelse, der er en minor-version eller mere fra serverens, efter at serverens udgivelse har kørt i 10 minutter, eller dens replikaer har kørt forskellige udgivelser side om side i 10 minutter. Serverens prerelease- og testbuilds sammenlignes ikke.

Sådan får du alle dele over på én udgivelse og de samme indstillinger:

- **Docker Compose:** sæt hver indstilling én gang i `config.env`, fjern den fra enhver `docker-compose.override.yml`, der sætter den for én tjeneste, og kør `npm start`. Den genskaber hver container på den udgivelse, `config.env` nævner (`APP_TAG`). `npm run update` opdaterer også de sonder og den Runner, Docker Compose kører.
- **Kubernetes:** sæt hver indstilling én gang for alle komponenter i dine values, ikke i én komponents `extraEnv`, og kør `helm upgrade`. Når nye pods ikke erstatter de gamle, viser `kubectl rollout status deployment/<name>` og `kubectl describe pod <pod>` hvorfor. Pods, der har beholdt en gammel værdi af en Secret, du har ændret, tager den nye, når de genstarter: `kubectl rollout restart deployment/<name>`.
- **En sonde eller Runner, du selv har startet:** hent `oneuptime/probe:<release>` eller `oneuptime/runner:<release>` til serverens udgivelse, og start den igen.

## Forbindelser ud af dit netværk

Fem forbindelser oprettes, medmindre du ændrer en indstilling:

- Én gang om dagen spørger appen GitHubs API (`api.github.com`), om der er kommet en nyere udgivelse. Den læser også de sikkerhedsmeddelelser, som OneUptime har offentliggjort, så dine masteradministratorer får besked, når en af dem berører den version, du kører ([Opdaterings- og sikkerhedstjek](/docs/self-hosted/update-checks)). Du slår det fra med `updateCheck.disabled: true` i Helm-chartet eller med `DISABLE_UPDATE_CHECK=true` i `config.env` på Docker Compose.
- Én gang om dagen fortæller appen `oneuptime.com` din installations adresse og hvilken version den kører, så OneUptime ved, hvilke installationer der stadig kører en udgivelse med et sikkerhedsproblem. Der sendes intet om dine brugere, projekter eller overvågningsdata. Du slår det fra med `instanceCheckIn.disabled: true` i Helm-chartet eller med `DISABLE_INSTANCE_CHECK_IN=true` i `config.env` på Docker Compose.
- Tilmelder nogen sig med »Underret mig om sikkerhedsrettelser og nye udgivelser« markeret, som den er fra start, sendes personens navn og e-mail, et eventuelt firma og telefonnummer samt din installations adresse og version til `oneuptime.com`. Fjern markeringen på et netværk uden internetadgang. Når det daglige kald ovenfor er slået fra, tilbyder formularen den ikke længere, og intet sendes.
- På Kubernetes falder sonder tilbage på de offentlige resolvere `8.8.8.8` og `1.1.1.1` efter din klynges egen DNS. Sæt `dnsConfig.nameservers` til `[]` for at holde alle opslag på din egen DNS.
- Hver sonde spørger google.com, facebook.com, microsoft.com, youtube.com og apple.com, om den stadig når internettet: når den starter, hvert tiende minut og efter et fejlet tjek af en offentlig adresse ([Når en sonde mister sin internetadgang](/docs/probe/custom-probe#når-en-sonde-mister-sin-internetadgang)). Du slår det fra med `probes.<name>.internetAccessCheckEnabled: false` i Helm-chartet eller med `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` i `config.env` på Docker Compose.

Alt andet forbinder sig kun udad, når du slår det til, og hver har en side, der nævner de præcise adresser, der skal tillades:

| Udgående forbindelse | Bruges til | Læs mere |
| --- | --- | --- |
| E-mail (SMTP eller SendGrids API) | Notifikationer og invitationer | [SMTP](/docs/emails/smtp) |
| Twilio | Sms og telefonopkald | [Twilio-integration](/docs/self-hosted/twilio-integration) |
| OneUptimes push-relay, Expo eller push-serveren for en telefon uden Google | Mobile push-notifikationer | [Push-notifikationer](/docs/self-hosted/push-notifications) |
| Slack og Microsoft Teams | Notifikationer og handlinger i arbejdsområdet | [Slack-integration](/docs/self-hosted/slack-integration) |
| En LLM-udbyder som OpenAI, Anthropic, Microsoft Foundry eller en model, du selv kører | OneUptime AI | [LLM-udbydere](/docs/ai/llm-provider) |
| `oneuptime.com` | Aktivering af en Enterprise-licens online | [Enterprise Edition](/docs/self-hosted/enterprise) |
| Let's Encrypt | Certifikater, som OneUptime selv bestiller: til din installations adresse med `PROVISION_SSL=true` (`ssl.provision` i Helm-chartet) og til statussiders egne domæner | [Statussidecertifikater](/docs/status-pages/branding-and-domains#ssl-certifikater) |
| Udstederen af et certifikat, på den adresse, certifikatet angiver | At spørge, om den har tilbagekaldt certifikatet for en `https`-adresse, som en af dine monitorer tjekker | [SSL-certifikat-monitor](/docs/monitor/ssl-certificate-monitor) |
| ClamAV's signaturopdateringer, fra `database.clamav.net` | Malwarescanning af de filer, folk sender, når du slår den ClamAV til, der følger med OneUptime | [Malwarescanning](/docs/forms/sharing-and-security#malwarescanning) |
| Den heartbeat-URL, du angiver, f.eks. den fra en Indgående anmodning-monitor på OneUptime Cloud | At fortælle nogen uden for OneUptime, når den, dens databaser eller dens workers stopper | [Hold øje med OneUptime udefra](/docs/installation/docker-compose#hold-øje-med-oneuptime-udefra) |

Forbindelser den anden vej – SendGrid, der leverer indgående e-mail, og Slack og Microsoft Teams, der kalder tilbage – kræver, at ingress kan nås fra internettet. Hvilke private adresser appen og sonder må nå, bestemmer du: se [Adgang til privat netværk](/docs/self-hosted/private-network-access).

OneUptimes logo ligger inde i hver e-mail, som OneUptime sender, så det vises selv på et netværk uden internetadgang, og når en e-mail åbnes, bliver ingen anden vært spurgt efter det. Et logo, du selv uploader, ligger også inde i e-mailen: dit eget logo, når det er en PNG, JPEG eller GIF, og en statussides logo, når det er en PNG, JPEG, GIF, WebP eller SVG, som OneUptime laver om til et billede i størrelse med e-mailens sidehoved. Alle andre billeder, du uploader, vises fra din OneUptime-URL, som de, der læser disse e-mails, skal kunne nå, og det samme gælder en statussides SVG-logo, hvis ord er tekst og ikke former.

## Næste trin

:::cards
- [Docker Compose](/docs/installation/docker-compose): Installer alle komponenter på én maskine.
- [Dimensionering og kapacitetsplanlægning](/docs/installation/sizing): Hvor meget CPU, hukommelse og disk hvert lag har brug for.
- [Egne sonder](/docs/probe/custom-probe): Kør en sonde inde i et andet netværk.
- [Enterprise Edition](/docs/self-hosted/enterprise): Hvad Enterprise-imagesne tilføjer, og hvordan licensering fungerer.
:::
