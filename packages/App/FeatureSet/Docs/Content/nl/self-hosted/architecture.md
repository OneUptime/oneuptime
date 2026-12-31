# Architectuur

Een zelf gehoste OneUptime-installatie bestaat uit een handvol containers: één ingress waar elk verzoek binnenkomt, één app-image dat het werk doet, sondes die de controles van uw monitoren uitvoeren en de gegevensopslagen. Deze pagina laat zien hoe ze in elkaar passen, wat elk onderdeel doet en welke verbindingen uw netwerk oversteken.

```mermaid title="Een zelf gehoste OneUptime-installatie"
flowchart TB
    People["Mensen en<br/>browsers"]
    Senders["Telemetrieverzenders:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agents"]
    Targets["Wat u bewaakt:<br/>intern en<br/>openbaar"]
    subgraph Install["Uw netwerk"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["App<br/>dashboards,<br/>statuspagina's,<br/>API, ingest,<br/>achtergrondtaken"]
        Runner["Globale Runner"]
        Probe["Sondes"]
        subgraph Data["Gegevensopslagen"]
            direction LR
            Postgres[("PostgreSQL<br/>configuratie,<br/>status en<br/>wachtrijen")]
            ClickHouse[("ClickHouse<br/>logs, metrics,<br/>traces")]
            Valkey[("Valkey<br/>(optioneel)<br/>cache, tellers<br/>en locks")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"taken claimen,<br/>resultaten<br/>sturen"| App
    Probe -->|"werk ophalen,<br/>resultaten<br/>sturen"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Wat dit laat zien

- Mensen bereiken OneUptime via de **ingress**, die TLS afhandelt en elk verzoek naar de app stuurt: het Dashboard, statuspagina's, de API en elk ingest-eindpunt waar telemetrie naartoe wordt gestuurd.
- De **app** bewaart zijn status en de wachtrijen van zijn achtergrondtaken in PostgreSQL, en telemetrie in ClickHouse. Zijn cache, tellers en locks staan in Valkey (de BSD-gelicentieerde fork van Redis 7.2) waar er een draait, en die geeft dan ook de live-updates door. De Helm-chart draait er een. Docker Compose doet dat alleen als u hem aanzet, en anders houdt de app ze zelf bij.
- **Sondes** kunnen binnen uw cluster draaien (aanbevolen) en/of elders in uw netwerk. Ze kunnen het volgende bewaken:
  - Interne/privé-services achter uw firewall.
  - Externe/openbare bronnen op internet.
- Sonderesultaten worden naar de app gestuurd, in PostgreSQL in de wachtrij gezet en door de achtergrondtaken in uw gegevensopslagen verwerkt. Een sonde elders in uw netwerk bereikt de app via de ingress, op uw OneUptime-URL.
- Telemetrie (metrics, traces, logs en meer) wordt door dezelfde app opgenomen en in ClickHouse opgeslagen.

> [!NOTE]
> Als u een externe PostgreSQL, Valkey (of Redis) of ClickHouse gebruikt in plaats van de meegeleverde, maakt de app in plaats daarvan verbinding met uw externe eindpunten. De logische stroom blijft hetzelfde.

## De onderdelen

| Onderdeel | Docker Compose-service | Helm-chart | Wat het doet |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Handelt TLS af, bedient uw hostnaam en de domeinen van uw statuspagina's en stuurt elk verzoek naar de app. |
| App | `app` | `app` | Het Dashboard, statuspagina's, de API- en ingest-eindpunten en, tenzij u ze afsplitst, de achtergrondtaken. |
| Worker | Onderdeel van `app` | `worker` (standaard uit) | De achtergrondtaken, in eigen pods, zodat zware wachtrijverwerking nooit concurreert met API-verzoeken. |
| Critical worker | Onderdeel van `app` | `criticalWorker` (aan vanaf het schaalprofiel medium) | Bereikbaarheidsoproepen en escalaties, de resultaten van de sondes, de evaluaties van de telemetriemonitoren en de vervolgstappen van nieuwe incidenten, in eigen pods, zodat een stroom telemetrie ze niet kan vertragen. |
| Telemetry writer | Onderdeel van `app` | `telemetryWriter` (standaard uit) | Een laag van vaste grootte die elke ClickHouse-insert uitvoert, zodat de inserts begrensd blijven hoe ver de workers ook schalen. |
| Probe | `probe-1` | `probes` | Voert monitorcontroles uit en stuurt de resultaten terug. Elke meegeleverde sonde is een globale sonde die alle projecten kunnen gebruiken. |
| Browser runner | `browser-runner` | `browserRunner` van elk van de `probes` | De browsers waarin een sonde haar synthetische monitoren uitvoert, naast de sonde. Alleen die sonde bereikt hem. |
| Globale Runner | `global-runner` | `globalRunner` | Een [globale Runner](/docs/runbooks/agents#globale-runners): hij voert de JavaScript-stappen uit van elk project dat geen eigen Runner kiest, elk in een sandbox die alleen het internet bereikt, en de codecorrecties van OneUptime AI in elke coderepository die er geen kiest. Hij heeft een eigen sleutel en verder niets van de server. Bash-, SSH- en kubectl-stappen draaien op [Runners](/docs/runbooks/agents) die u installeert waar ze moeten draaien. |
| PostgreSQL | `postgres` | `postgresql`, of `postgresOperator.cnpg` | Projecten, monitoren, incidenten, gebruikers en elke andere instelling en status. De wachtrijen van de achtergrondtaken. |
| ClickHouse | `clickhouse` | `clickhouse`, of `clickhouseOperator.altinity` | Logs, metrics, traces, exceptions, profielen en monitorlogs. |
| Valkey | `valkey` | `valkey`, standaard uit | De cache, tellers, locks en kortlevende status zoals openstaande push-ontvangstbewijzen, waar er een draait. Meer dan één replica van de app heeft hem nodig. |
| ClamAV | `clamav` | `clamav` (standaard uit) | Scant de bestanden die mensen sturen op malware voordat ze worden opgeslagen. Draait alleen als u het aanzet: `COMPOSE_PROFILES=clamav` met Docker Compose, `clamav.enabled` met Helm. |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway` (standaard uit) | Voert de telefoongesprekken van OneUptime via uw eigen SIP-telefooncentrale, met spraak die op de server wordt gemaakt, voor een installatie die geen telefonieprovider kan bereiken (zie [Air-gapped SMS en oproepen](/docs/self-hosted/air-gapped-sms-and-calls)). Draait alleen als u het aanzet: `COMPOSE_PROFILES=sip-voice-gateway` met Docker Compose, `sipVoiceGateway.enabled` met Helm. |

Alle rollen van de app zijn hetzelfde image: Docker Compose draait ze in één `app`-container, en de Helm-chart kan de worker en de telemetry writer als eigen deployments draaien. Hoe u elke laag dimensioneert, leest u in [Sizing en capaciteitsplanning](/docs/installation/sizing).

## De achtergrondtaken

Het meeste wat OneUptime uit zichzelf doet, draait als achtergrondtaken, via wachtrijen in PostgreSQL: bereikbaarheidsoproepen en escalaties, heartbeatcontroles, meldingen aan abonnees, de resultaten van sondes, workflows, runbooks, en de waarschuwingen die OneUptime over zichzelf naar zijn hoofdbeheerders stuurt.

Een server werkt de wachtrijen af, tenzij hij draait met `DISABLE_QUEUE_WORKERS=true`:

- **Docker Compose:** de `app`-container werkt ze af. Gebruikt u het `worker`-profiel van `docker-compose.scale.yml`, stel dan `DISABLE_QUEUE_WORKERS=true` in; dan werken de `worker`-containers ze af.
- **Kubernetes:** de `app`-pods werken ze af. Met `worker.enabled` stelt de chart `DISABLE_QUEUE_WORKERS=true` in op de `app`-pods, en dan werken de `<release>-worker`-pods ze af.

`WORKER_QUEUES` noemt de wachtrijen waaruit een server taken haalt, zodat de taken die mensen oproepen, los van de massa telemetrie draaien. Vanaf het schaalprofiel medium draait de chart `<release>-critical-worker`-pods, die als enige de bereikbaarheidsoproepen en escalaties, de resultaten van de sondes, de evaluaties van de telemetriemonitoren en de vervolgstappen van nieuwe incidenten oppakken (`WORKER_QUEUES=critical`), en laten de `app`- en `worker`-pods die wachtrijen aan hen over (`WORKER_QUEUES=-critical`): een stroom telemetrie kan de oproepen dan niet vertragen. Bij Docker Compose doet het `critical-worker`-profiel van `docker-compose.scale.yml` hetzelfde.

Bij de Enterprise Edition toont **Admin Dashboard > OneUptime-gezondheid > Achtergrondwachtrijen** hoeveel workers de taken van elke wachtrij oppakken, en welke versie elk van hen draait.

### Wanneer geen server de wachtrijen afwerkt

Wanneer geen enkele server taken uit een wachtrij haalt, wachten de taken ervan en draait er geen, terwijl de wachtrij er rustig uitziet: van elke geplande taak wacht er maar één uitvoering, de volgende, dus bijna niets telt als wachtend. Het overzicht bovenaan **OneUptime-gezondheid**, `npm run doctor` en `HelmChart/Public/diagnose.sh` noemen zulke wachtrijen, als iets om op te lossen wanneer bereikbaarheidsoproepen of meldingen erbij zijn. Ze zeggen ook wanneer de geplande taken van een wachtrij meer dan vijf minuten te laat zijn terwijl er een worker verbonden is, en wanneer de eigen controles van OneUptime, die hoofdbeheerders hun waarschuwingen en capaciteitsmails sturen, 15 minuten niet hebben gedraaid.

Zo laat u een server de wachtrijen weer afwerken:

- **Docker Compose:** stel `DISABLE_QUEUE_WORKERS=false` in `config.env` in, zodat de `app`-container ze afwerkt. Of houd de `worker`-containers: zet `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` en `COMPOSE_PROFILES=worker` in `config.env`, zodat `npm start` en `npm run update` ze behouden. Voer daarna `npm start` uit. Draaien de `worker`-containers, lees dan hun log met `npm run logs -- worker`.
- **Kubernetes:** kijk waarom de worker-pods geen taken oppakken:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Pods die steeds opnieuw starten, hebben vaak te weinig geheugen: verhoog `worker.resources` en voer daarna `helm upgrade` uit.

Zijn het de wachtrijen die `WORKER_QUEUES=-critical` aan de kritieke workers overlaat (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` en `RecordCreatedFollowUp`), dan noemt de oplossing in plaats daarvan de kritieke workers. Controleer bij Docker Compose of `COMPOSE_PROFILES` `critical-worker` noemt, voer `npm start` uit en lees hun log met `npm run logs -- critical-worker`: de taken van die wachtrijen zeggen daar waarom ze mislukken. Kijk bij Kubernetes op dezelfde manier waarom de `<release>-critical-worker`-pods geen taken oppakken, en in hun log waarom de taken van die wachtrijen mislukken; verhoog `criticalWorker.resources` voor pods die steeds opnieuw starten. Lopen de kritieke workers achter, dan noemt OneUptime-gezondheid `CRITICAL_WORKER_REPLICAS` bij Docker Compose, en `criticalWorker.keda.maxReplicas` of `criticalWorker.replicaCount` bij Kubernetes.

OneUptime telt de workers in PostgreSQL, waar elke worker om de 30 seconden meldt dat hij taken uit een wachtrij haalt. Kan dat niet worden gelezen, dan zegt OneUptime dat in plaats van de wachtrijen gezond te noemen: het overzicht bovenaan **OneUptime-gezondheid**, `npm run doctor` en `HelmChart/Public/diagnose.sh` noemen **Wachtrijworkers** als een controle die niet kon worden uitgevoerd, en de pagina Achtergrondwachtrijen toont hun workers als onbekend.

### Wanneer een geplande taak stopt of blijft mislukken

OneUptime draait zo'n 240 geplande taken op deze wachtrijen: bereikbaarheidsescalaties, heartbeatcontroles, bewaartermijnen, het vernieuwen van certificaten en, bij de Enterprise Edition, back-ups. Elke uitvoering legt in PostgreSQL vast wanneer ze begon, hoe lang ze duurde en hoe ze eindigde, of u de eigen telemetrie van OneUptime nu ergens naartoe stuurt of niet. **Admin Dashboard > OneUptime-gezondheid > Geplande taken** somt elke taak op, in elke editie, met haar schema, haar laatste uitvoering, hoe die eindigde en hoeveel uitvoeringen op rij mislukten.

Het overzicht bovenaan **OneUptime-gezondheid**, `npm run doctor` en `HelmChart/Public/diagnose.sh` noemen:

- een taak die gedurende drie van haar intervallen niet is gestart: haar volgende uitvoering is mogelijk niet in de wachtrij gezet. Een taak op een wachtrij die geen server afwerkt, wordt overgelaten aan de bevinding van die wachtrij, hierboven.
- een taak waarvan de laatste drie uitvoeringen mislukten of door hun tijd heen raakten, met haar laatste fout. Een uitvoering die mislukt, wordt niet opnieuw gedraaid: de volgende geplande uitvoering van de taak is de nieuwe poging.
- een taak waarvan de laatste drie uitvoeringen werden overgeslagen omdat de vorige uitvoering nog bezig was: een uitvoering duurt langer dan het schema van de taak toelaat, dus de taak draait minder vaak dan haar schema zegt.

Een taak die niet is gestart, of blijft mislukken, is iets om op te lossen wanneer het een bereikbaarheids-, escalatie- of heartbeattaak is, en anders het bekijken waard. Een taak die wordt overgeslagen, is het bekijken waard. Van een taak die haar dispatcher alleen draait wanneer er werk is, zoals een taak voor eigenaarsmeldingen, wordt nooit gezegd dat ze niet draait: van haar dispatcher wel. Op een nieuwe installatie wordt een taak zonder vastgelegde uitvoering pas genoemd wanneer drie van haar intervallen voorbij zijn.

Een taak die stopte, draait weer zodra haar volgende uitvoering in de wachtrij staat: elke server die de wachtrijen afwerkt, zet bij zijn start de volgende uitvoering van elke taak in de wachtrij, en zet een verdwenen uitvoering er binnen enkele seconden na haar tijdstip opnieuw in. Hij logt elke uitvoering die hij niet in de wachtrij kon zetten als een fout, met `Could not queue the run of`. Om te zien waarom een taak mislukt, zoekt u in het log van die servers naar de naam van de taak:

- **Docker Compose:** `npm run logs -- app`, of `npm run logs -- worker` wanneer de `worker`-containers de wachtrijen afwerken.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, of `kubectl logs deploy/<release>-worker` wanneer `worker.enabled` is ingesteld.

### Wanneer achtergrondtaken blijven mislukken

Elke achtergrondtaak die definitief mislukt, na haar laatste poging, wordt per wachtrij in PostgreSQL bewaard, met haar gegevens, haar laatste fout en de laatste regels die ze logde, beide zonder geheimen. Een wachtrij bewaart haar laatste 100 mislukte taken, `MonitorIngest` en `TelemetryMonitorEvaluation` hun laatste 50, en het auditlog meer, zoals hieronder beschreven. Een uitvoering die stopt bij haar tijdslimiet en binnen haar respijttijd afrondt, is geen mislukking.

**Admin Dashboard > OneUptime-gezondheid > Achtergrondwachtrijen** somt, in elke editie, de achtergrondtaken op die het afgelopen uur mislukten: hoe vaak elke taak in de laatste 15 minuten en in het uur mislukte, wanneer ze voor het eerst en voor het laatst mislukte, en waarom ze het laatst mislukte. Alleen de mislukte taken die de wachtrij bewaart, tellen mee. Wanneer 10 of meer taken van één wachtrij in de laatste 15 minuten mislukten, noemen het overzicht bovenaan **OneUptime-gezondheid**, `npm run doctor` en `HelmChart/Public/diagnose.sh` die wachtrij, de taak die het laatst mislukte en haar fout, als het bekijken waard. Bij de Enterprise Edition toont **Admin Dashboard > OneUptime-gezondheid > Achtergrondwachtrijen** die wachtrij als falend, en een wachtrij met minder mislukkingen in het afgelopen uur met hoeveel. De mislukte taken die een wachtrij bewaart, hoe oud ook, maken haar niet meer rood.

Om te zien waarom de taken mislukken, leest u de fout die de lijst toont en daarna het log van de servers die de wachtrijen afwerken, met de opdrachten hierboven: elke mislukking wordt gelogd als `Queue job failed`, met de naam van de taak. Verhelp wat de fout noemt, vaak een mailserver, een webhook of een andere dienst die OneUptime weigert. Zodra de taken niet meer mislukken, dalen de aantallen naarmate het uur verstrijkt.

Hebt u het verholpen, draai de mislukte taken dan opnieuw. Elke taak in de lijst heeft **Opnieuw proberen**, dat elke mislukte taak ervan nog één keer draait, en **Verwerpen**, dat ze met hun gegevens verwijdert zodra u dat bevestigt. Beide werken op elke mislukte taak ervan die de wachtrij bewaart, hoe oud ook. Bij de Enterprise Edition toont **Fouten bekijken** naast een wachtrij op **Achtergrondwachtrijen** de mislukte taken ervan, met **Alles opnieuw proberen** en **Alles verwerpen**. Alleen een hoofdbeheerder kan ze gebruiken, en **Admin Dashboard > OneUptime-gezondheid > Gezondheidslogboek** legt elk gebruik vast: wie, welke wachtrij en taak, en hoeveel taken. U hebt het wachtrijdashboard (`ENABLE_QUEUE_DASHBOARD`) hier niet meer voor nodig.

### Wanneer auditlogvermeldingen niet konden worden opgeslagen

Een worker slaat elke auditlogvermelding op in ClickHouse. Weigert ClickHouse de insert, dan wordt de taak met de vermelding ongeveer een dag lang opnieuw geprobeerd. Een taak die dan nog mislukt, wordt bewaard bij de mislukte taken van het auditlog, de laatste 10.000 ervan, hoe oud ook: herstarts, deploys en nieuwe workers verwijderen ze niet meer. Haar vermeldingen zijn nergens anders opgeslagen.

Zolang het auditlog er een bewaart, zeggen het overzicht bovenaan **OneUptime-gezondheid** en `npm run doctor` dat, met minstens hoeveel vermeldingen: elke taak bevat één vermelding of meer. Zodra ClickHouse weer inserts aanneemt, bijvoorbeeld zodra de schijf ervan ruimte heeft, kiest u **Opnieuw proberen** onder die bevinding op de eerste pagina van **OneUptime-gezondheid**. Elke taak draait nog één keer, en haar vermeldingen verschijnen in het auditlog zodra een worker ze opslaat, met als tijdstip het moment waarop ze worden opgeslagen. Bij de Enterprise Edition doet **Alles opnieuw proberen** in de mislukkingen van de wachtrij `AuditLogWrite` op **Achtergrondwachtrijen** dat ook. **Verwerpen** verwijdert de vermeldingen definitief. Alleen een hoofdbeheerder kan een van beide doen, en **Admin Dashboard > OneUptime-gezondheid > Gezondheidslogboek** legt elk gebruik vast.

### Wanneer een proces steeds opnieuw start

Elk serverproces van OneUptime (de app, en de worker, ingest en telemetry writer waar die apart draaien) meldt elke 10 seconden aan Valkey: zijn versie, zijn geheugen en hoe lang zijn event loop geblokkeerd was. **Admin Dashboard > OneUptime-gezondheid > Processen** somt ze op, in elke editie, met hoe elke run van de afgelopen 24 uur eindigde: gestopt, beëindigd zonder netjes af te sluiten, gecrasht, of niet gestart, met de eerste regel van de fout. Een mislukte start blijft een dag in de lijst staan, zodat u ook nadat u het hebt verholpen nog kunt lezen waarom.

Het overzicht bovenaan **OneUptime-gezondheid**, `npm run doctor` en `HelmChart/Public/diagnose.sh` zeggen wanneer:

- een container of pod in een uur 3 keer of vaker opnieuw is gestart na runs die eindigden zonder netjes af te sluiten, crashten of niet startten. Vanaf 10 keer is het iets om op te lossen. Een rolling upgrade, een scale-out en `docker compose restart` tellen niet mee: die stoppen elk proces netjes, of starten nieuwe pods;
- een proces in elk van zijn laatste drie meldingen meer dan 90% van de geheugenlimiet van zijn container gebruikte, of, van een oudere release, die op Node.js draait, meer dan 90% van zijn heap;
- de event loop van een proces in elk van zijn laatste drie meldingen een seconde of langer geblokkeerd was;
- geen enkel proces van een rol zich al een tijd heeft gemeld, en de laatste niet netjes stopten.

Een run die eindigde zonder netjes af te sluiten, is afgebroken: meestal omdat het geheugen op was, soms door een mislukte health check of een verloren node. Gebruikte hij op het laatst 90% of meer van zijn geheugen, dan zegt OneUptime dat het geheugen waarschijnlijk op was. Zo geeft u een proces meer geheugen:

- **Docker Compose:** De containers van OneUptime hebben geen geheugenlimiet, dus geef de server meer geheugen. Zet op een kleine server in plaats daarvan het profiel voor weinig RAM aan: stel `ONEUPTIME_COMPOSE_OVERLAY=low-ram` en `SERVER_PRODUCTS=monitoring-and-status-pages` in `config.env` in en voer daarna `npm start` uit. Met dat profiel heeft elke container een geheugenlimiet: verhoog die van de app door `mem_limit` onder `app` in `docker-compose.override.yml` in te stellen en voer daarna `npm start` uit. Lees met `docker compose logs app` wat een container logde voordat hij stopte.
- **Kubernetes:** verhoog `app.resources.limits.memory` in uw waarden (hetzelfde onder `worker`, `telemetryWriter` of `ingest` voor die pods) en voer daarna `helm upgrade` uit. Lees met `kubectl logs --previous <pod>` wat een pod logde vóór zijn laatste herstart.

Ligt Valkey eruit, dan kan de pagina de processen niet opsommen, en noemt OneUptime-gezondheid ze bij de controles die het niet kon uitvoeren.

### Wanneer delen van OneUptime verschillende versies of instellingen draaien

Na een upgrade blijft een deel van OneUptime dat niet is meegegaan de oude versie draaien: een nieuwe pod die zijn image niet kan ophalen, zodat de oude blijft draaien, een worker die vastzit aan een oudere tag, een container die niet opnieuw is gemaakt, een globale sonde of Runner die u zelf hebt gestart. **Admin Dashboard > OneUptime-gezondheid > Versies** somt in elke editie de versie, build en editie van deze server op, elk serverproces, elke globale sonde en haar replica's, elke globale Runner, en de versie die PostgreSQL, ClickHouse en Valkey elk melden. Een deel op een andere versie dan de server wordt gemarkeerd, met hoe u het bijwerkt.

**Admin Dashboard > OneUptime-gezondheid > Globale sondes** somt in elke editie de globale sondes en globale Runners samen op: of elk ervan verbonden is, zijn versie tegenover die van de server, en wanneer hij voor het laatst is gezien. De rij van een globale sonde zegt ook wanneer ze achterloopt, hoeveel van haar replica's rapporteren, hoeveel daarvan problemen hebben, hoe druk ze zijn, hoeveel resultaten ze hebben weggegooid, en de autoscaler die ze draait. De bevindingen van OneUptime-gezondheid die een sonde of een Runner noemen, staan op de rij ervan, en elk ervan opent het overzicht, waar de oplossing staat. Zolang Runbooks en Code allebei uit staan, draait er geen werk op een Runner, dus wordt er geen getoond.

**Admin Dashboard > OneUptime-gezondheid > Globale sondes** somt in elke editie onder **Sondereplica's** elke replica op van elke verbonden sonde die de afgelopen 5 minuten heeft gerapporteerd, met wat die replica rapporteerde: haar versie, wanneer ze voor het laatst rapporteerde, wat er mis mee is en sinds wanneer ze draait, hoeveel controles, synthetische browsercontroles en bevragingen van netwerkapparaten ze tegelijk uitvoert van hoeveel ze er mag uitvoeren, de resultaten die wachten om te worden verzonden en de resultaten die ze sinds haar start heeft weggegooid, haar langste stilstand, haar geheugen, en of ze kan pingen en een browser kan draaien. Het getal waarover een bevinding van OneUptime-gezondheid gaat, is gemarkeerd: in rood waar resultaten of controles verloren gingen, anders in amber. OneUptime-gezondheid leest eerst de replica's van elke verbonden globale sonde, daarna die van de aangepaste sondes die het laatst rapporteerden, tot 200 sondes in totaal, zodat de bevindingen van een globale sonde nooit wegvallen wanneer er veel aangepaste sondes verbonden zijn.

Elk serverproces meldt ook wat het van zijn eigen instellingen leest. Het overzicht bovenaan **OneUptime-gezondheid**, `npm run doctor` en `HelmChart/Public/diagnose.sh` zeggen wanneer:

- serverprocessen meer dan 10 minuten verschillende versies naast elkaar hebben gedraaid, met de rollen en hosts op elke versie. Een rolling upgrade vervangt zijn pods binnen enkele minuten en wordt niet gemeld;
- een instelling die elk proces moet delen, meer dan 10 minuten tussen hen verschilt: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` en `HTTP_PROTOCOL`, en `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` tussen de processen app, ingest en worker. De bevinding noemt de instelling en de processen aan elke kant, nooit een waarde. Elk proces vergelijkt een vingerafdruk met een sleutel, nooit de waarde of een gewone hash ervan, en de vingerafdrukken verlaten de server nooit;
- `NODE_TLS_REJECT_UNAUTHORIZED=0`, of een meegeleverde `ENCRYPTION_SECRET`, in sommige processen is ingesteld en in andere niet, met hun namen, welk proces ook antwoordt;
- een instelling in een proces een ongeldige waarde heeft, met de rollen die in plaats daarvan haar standaardwaarde gebruiken, zoals `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- een verbonden globale sonde een versie draait die een minor-versie of meer van die van de server afwijkt, nadat de versie van de server 10 minuten heeft gedraaid, of haar replica's 10 minuten verschillende versies naast elkaar hebben gedraaid. Pre-release- en testbuilds van de server worden niet vergeleken.

Zo brengt u elk deel naar één versie en dezelfde instellingen:

- **Docker Compose:** stel elke instelling één keer in `config.env` in, haal haar uit elke `docker-compose.override.yml` die haar voor één service instelt, en voer `npm start` uit. Dat maakt elke container opnieuw op de versie die `config.env` noemt (`APP_TAG`). `npm run update` werkt ook de sondes en de Runner bij die Docker Compose draait.
- **Kubernetes:** stel elke instelling één keer in voor elk onderdeel in uw waarden, niet in de `extraEnv` van één onderdeel, en voer `helm upgrade` uit. Vervangen nieuwe pods de oude niet, dan tonen `kubectl rollout status deployment/<name>` en `kubectl describe pod <pod>` waarom. Pods die een oude waarde hebben gehouden van een Secret die u hebt gewijzigd, nemen de nieuwe over wanneer ze opnieuw starten: `kubectl rollout restart deployment/<name>`.
- **Een sonde of Runner die u zelf hebt gestart:** haal `oneuptime/probe:<release>` of `oneuptime/runner:<release>` op voor de versie van de server, en start die opnieuw.

## Verbindingen uit uw netwerk

Vijf verbindingen worden gemaakt, tenzij u een instelling wijzigt:

- Eén keer per dag vraagt de app aan de API van GitHub (`api.github.com`) of er een nieuwere versie is. Ook leest de app de beveiligingsadviezen die OneUptime heeft gepubliceerd, zodat uw hoofdbeheerders te horen krijgen wanneer een ervan de versie treft die u draait ([Update- en beveiligingscontroles](/docs/self-hosted/update-checks)). Zet dit uit met `updateCheck.disabled: true` in de Helm-chart, of met `DISABLE_UPDATE_CHECK=true` in `config.env` bij Docker Compose.
- Eén keer per dag meldt de app het adres van uw installatie en de versie die ze draait aan `oneuptime.com`, zodat OneUptime weet welke installaties nog een versie met een beveiligingsprobleem draaien. Er wordt niets over uw gebruikers, projecten of monitoringgegevens verstuurd. Zet dit uit met `instanceCheckIn.disabled: true` in de Helm-chart, of met `DISABLE_INSTANCE_CHECK_IN=true` in `config.env` bij Docker Compose.
- Bij een aanmelding met „Stel mij op de hoogte van beveiligingspatches en nieuwe versies” aangevinkt, zoals het in het begin staat, gaan de naam en het e-mailadres van die persoon, een opgegeven bedrijf en telefoonnummer, en het adres en de versie van uw installatie naar `oneuptime.com`. Vink het uit op een netwerk zonder internettoegang. Staat de dagelijkse aanroep hierboven uit, dan biedt het formulier het vakje niet meer aan en wordt er niets verstuurd.
- Op Kubernetes vallen sondes na de eigen DNS van uw cluster terug op de openbare resolvers `8.8.8.8` en `1.1.1.1`. Zet `dnsConfig.nameservers` op `[]` om elke lookup op uw eigen DNS te houden.
- Elke sonde vraagt google.com, facebook.com, microsoft.com, youtube.com en apple.com of ze het internet nog bereikt: bij het starten, elke tien minuten en na een mislukte controle van een openbaar adres ([Wanneer een sonde haar internettoegang verliest](/docs/probe/custom-probe#wanneer-een-sonde-haar-internettoegang-verliest)). Zet dit uit met `probes.<name>.internetAccessCheckEnabled: false` in de Helm-chart, of met `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` in `config.env` bij Docker Compose.

Al het andere maakt alleen verbinding naar buiten als u het inschakelt, en voor elk is er een pagina die de exacte adressen noemt die u moet toestaan:

| Uitgaande verbinding | Gebruikt voor | Meer lezen |
| --- | --- | --- |
| E-mail (SMTP, of de API van SendGrid) | Meldingen en uitnodigingen | [SMTP](/docs/emails/smtp) |
| Twilio | Sms en telefoongesprekken | [Twilio-integratie](/docs/self-hosted/twilio-integration) |
| De push-relay van OneUptime, Expo of de pushserver van een telefoon zonder Google | Mobiele pushmeldingen | [Pushmeldingen](/docs/self-hosted/push-notifications) |
| Slack en Microsoft Teams | Meldingen en acties in de werkruimte | [Slack-integratie](/docs/self-hosted/slack-integration) |
| Een LLM-provider, zoals OpenAI, Anthropic, Microsoft Foundry of een model dat u zelf draait | OneUptime AI | [LLM-providers](/docs/ai/llm-provider) |
| `oneuptime.com` | Een Enterprise-licentie online activeren | [Enterprise Edition](/docs/self-hosted/enterprise) |
| Let's Encrypt | Certificaten die OneUptime zelf aanvraagt: voor het adres van uw installatie met `PROVISION_SSL=true` (`ssl.provision` in de Helm-chart), en voor eigen domeinen van statuspagina's | [Certificaten van statuspagina's](/docs/status-pages/branding-and-domains#ssl-certificaten) |
| De uitgever van een certificaat, op het adres dat het certificaat noemt | Vragen of die het certificaat heeft ingetrokken van een `https`-adres dat een van uw monitoren controleert | [SSL-certificaat-monitor](/docs/monitor/ssl-certificate-monitor) |
| Updates van ClamAV-handtekeningen, van `database.clamav.net` | Malwarescans van de bestanden die mensen sturen, zodra u de ClamAV inschakelt die bij OneUptime hoort | [Malwarescan](/docs/forms/sharing-and-security#malwarescan) |
| De heartbeat-URL die u instelt, zoals die van een monitor voor inkomende verzoeken op OneUptime Cloud | Iemand buiten OneUptime laten weten wanneer OneUptime, de databases of de workers stoppen | [OneUptime van buitenaf bewaken](/docs/installation/docker-compose#oneuptime-van-buitenaf-bewaken) |

Verbindingen in de andere richting – SendGrid dat inkomende e-mail aflevert, Slack en Microsoft Teams die terugbellen – vereisen dat de ingress vanaf internet bereikbaar is. Welke privéadressen de app en de sondes mogen bereiken, bepaalt u zelf: zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access).

Het logo van OneUptime zit in elke e-mail die OneUptime verstuurt, dus het verschijnt ook op een netwerk zonder internettoegang, en bij het openen van een e-mail wordt geen andere host om iets gevraagd. Een logo dat u zelf uploadt, zit ook in de e-mail zelf: uw eigen logo als het een PNG, JPEG of GIF is, en het logo van een statuspagina als het een PNG, JPEG, GIF, WebP of SVG is, waar OneUptime een afbeelding op het formaat van de koptekst van de e-mail van maakt. Elke andere afbeelding die u uploadt, wordt getoond vanaf uw OneUptime-URL, die de lezers van die e-mails moeten kunnen bereiken, en dat geldt ook voor het SVG-logo van een statuspagina waarvan de woorden tekst zijn in plaats van vormen.

## Volgende stappen

:::cards
- [Docker Compose](/docs/installation/docker-compose): Installeer alle onderdelen op één machine.
- [Sizing en capaciteitsplanning](/docs/installation/sizing): Hoeveel CPU, geheugen en schijfruimte elke laag nodig heeft.
- [Aangepaste sondes](/docs/probe/custom-probe): Draai een sonde binnen een ander netwerk.
- [Enterprise Edition](/docs/self-hosted/enterprise): Wat de Enterprise-images toevoegen en hoe licenties werken.
:::
