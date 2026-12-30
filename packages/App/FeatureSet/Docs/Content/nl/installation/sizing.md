# Sizing en capaciteitsplanning

Plan de CPU, het geheugen en de schijf voor een zelf gehoste OneUptime op Kubernetes met de [Helm-chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime). Dimensioneer de drie gegevensopslagen – **ClickHouse**, **PostgreSQL** en **Valkey** – en de applicatie apart, begin bij een van de niveaus hieronder en stel bij zodra u echte cijfers hebt.

> [!IMPORTANT]
> De standaardwaarden van de chart zijn geen productiedimensionering. Zonder `scale`-profiel vragen de diensten die hij draait **weinig CPU en geheugen**, samen ongeveer 2 CPU's en 4 GiB, en PostgreSQL en ClickHouse krijgen geen geheugenlimiet en kleine volumes van **25 Gi**, zodat de chart op elk cluster te installeren is. Stel voor alles wat verder gaat dan een proef het `scale`-profiel en de volumes in die de [startniveaus](#startniveaus) voor uw telemetrie geven.

Gebruikt u in plaats daarvan de Docker Compose-installatie op één server? Die is eenvoudiger te dimensioneren: zie de [vereisten](/docs/installation/docker-compose#vereisten) (aanbevolen: 16 GB geheugen, 8 cores en 400 GB schijf).

:::cards
- [Wat elke gegevensopslag laat groeien](#wat-elke-gegevensopslag-laat-groeien): Drie opslagen die met drie verschillende dingen groeien.
- [Startniveaus](#startniveaus): Het `scale`-profiel en de volumes voor uw telemetrie.
- [Hoge beschikbaarheid](#hoge-beschikbaarheid): Replica's en failover voor elke gegevensopslag.
- [Bewaartermijn](#de-bewaartermijn-en-het-effect-op-opslag): De instelling die uw schijf vermenigvuldigt.
:::

## Uw installatie dimensioneren

:::steps
1. Zoek uit hoeveel telemetrie u verstuurt: de GB aan logs, metrics en traces per dag. Meet het op een kleine installatie als dat kan.
2. Bepaal hoeveel dagen u het bewaart. De bewaartermijn vermenigvuldigt de schijf van ClickHouse (zie [Bewaartermijn](#de-bewaartermijn-en-het-effect-op-opslag)).
3. Bereken de schijf van ClickHouse met de [opslagformule](#opslagformule), en die van PostgreSQL en Valkey uit hun eigen secties.
4. Zoek uw telemetrie en bewaartermijn op in de [startniveaus](#startniveaus), en stel het `scale`-profiel en de volumes die daar staan in uw Helm-values in.
5. Zet [hoge beschikbaarheid](#hoge-beschikbaarheid) aan voor de gegevensopslagen die het nodig hebben, volg daarna het echte gebruik en stel bij.
:::

## Wat elke gegevensopslag laat groeien

OneUptime heeft in productie drie gegevensopslagen nodig. Elk groeit met iets anders, dus dimensioneer ze los van elkaar.

```mermaid title="Waarmee elke gegevensopslag groeit"
flowchart TB
    Tel["Logs, metrics,<br/>traces"] -->|"ingestiesnelheid<br/>× bewaartermijn"| CH[("ClickHouse")]
    State["Monitoren,<br/>incidenten,<br/>gebruikers,<br/>takenwachtrijen"] -->|"aantal<br/>entiteiten,<br/>geschiedenis<br/>en taken"| PG[("PostgreSQL")]
    Work["Cache, tellers,<br/>locks"] -->|"activiteit"| VK[("Valkey")]
```

| Gegevensopslag | Wat erin staat | Wat de omvang bepaalt |
| --- | --- | --- |
| **ClickHouse** | Alle telemetrie – logs, metrics, traces, exceptions, profielen | Telemetrie: **ingestiesnelheid × bewaartermijn**. Dit is ~95% van uw opslag en de grootste kostenpost. |
| **PostgreSQL** | Configuratie en status – monitoren, incidenten, alerts, gebruikers, teams, projecten, workflows, statuspagina's, dashboards. De wachtrijen van de achtergrondtaken | **Aantal entiteiten en geschiedenis**, niet het telemetrievolume. Groeit langzaam. De schrijfacties groeien met de taken. |
| **Valkey** | Cache, tellers, locks en live-updates | **Activiteit**: gelijktijdige verzoeken, aanmeldingen en open pagina's. Geheugengebonden en bescheiden. Geen bron van waarheid. |

OneUptime heeft nooit objectopslag (S3, MinIO) nodig om te draaien. Met de Helm-chart kan ClickHouse oudere telemetrie bewaren in een eigen S3-, GCS- of Azure-bucket, als koude laag: zie [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Ook back-ups naar objectopslag hebben een bucket nodig: de Barman Cloud-plugin voor CloudNativePG, of [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) voor ClickHouse. De eigen CloudNativePG-back-up van de chart (`postgresOperator.cnpg.backup`) maakt volumesnapshots en heeft geen objectopslag nodig. CloudNativePG verwijdert oude snapshots nooit: ruim ze zelf op, anders blijven ze groeien.

## ClickHouse – de belangrijkste factor

Bijna al uw opslag en een groot deel van uw geheugen gaan naar ClickHouse, omdat elke logregel, elk metricpunt, elke trace-span en elke exception daar staat.

### Opslagformule

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

Die ene dag extra staat op schijf vóór de verwijdering van elke middernacht (zie [Bewaartermijn](#de-bewaartermijn-en-het-effect-op-opslag)). De compressie hangt af van het signaal; de [startniveaus](#startniveaus) gaan uit van 3, een mix van logs en metrics:

| Signaal | Gebruikelijke compressie | Wat haar verandert |
| --- | --- | --- |
| Logs | Ongeveer 5:1 | Logs comprimeren goed. |
| Metrics | Ongeveer 2:1 | Een hoge **kardinaliteit** van labels laat schijf en geheugen sneller groeien dan het ruwe volume. Houd de kardinaliteit van labels laag. |
| Traces | Daartussenin | De span-attributen die u verstuurt. |

### Rekenvoorbeeld

Een vloot van **10 clusters**, elk met zo'n 10 nodes en 100 pods die op INFO-niveau loggen, produceert ruwweg **50–150 GB ruwe logs per cluster in 30 dagen** (ongeveer 1,7–5 GB per dag per cluster). Over de hele vloot, met metrics en traces erbij en na compressie, reserveert u ruwweg **5–15 GB gecomprimeerde telemetrie per dag**.

| Bewaartermijn | Eén replica | 2 replica's + 30% reserve |
| --- | --- | --- |
| 30 dagen | ~150–450 GB | **~0,4–1,2 TB** |
| 90 dagen | ~0,45–1,35 TB | **~1,2–3,5 TB** |

De opslag groeit **lineair met de bewaartermijn**: een venster van 90 dagen kost ongeveer drie keer zoveel als een van 30.

Zodra de server draait, toont **Admin Dashboard → OneUptime-gezondheid → Capaciteit** hoe vol de schijf van ClickHouse is, de laatste 30 dagen ervan en wanneer hij vol raakt, en krijgen de hoofdbeheerders een e-mail bij 80%, of zodra verwacht wordt dat hij binnen 14 dagen vol raakt, en nog eens bij 90%. Zie [ClickHouse-schijf](/docs/self-hosted/clickhouse-disk).

### Geheugen en schijftype

- **Gebruik NVMe of SSD.** Telemetrie is schrijfintensief, met pieken van aggregatielezingen; ClickHouse heeft het zwaar op draaiende schijven.
- **Geef ClickHouse ruim geheugen.** Aggregatiequery's vragen veel geheugen. Dimensioneer het geheugen als vuistregel op 25–50% van uw *hete* (recent opgevraagde) gecomprimeerde gegevens, met een praktische ondergrens van 16 GB voor elke echte productievloot.
- **Houd de kardinaliteit van metrics in de hand.** Dat is de grootste afzonderlijke hefboom op het geheugen en de schijf van ClickHouse. Dwing labelconventies met lage kardinaliteit af waar u metrics verzamelt, en volg het aantal actieve series.

## PostgreSQL – configuratie en status

PostgreSQL slaat uw configuratie en operationele status op, geen telemetrie, dus het groeit langzaam en blijft klein naast ClickHouse. Zelfs grote installaties blijven meestal in de tientallen GB. Het standaardvolume van **25 Gi** volstaat voor kleine installaties; reken op 50–100 GB voor grotere, met ruimte voor de geschiedenis van incidenten en alerts.

Het bevat ook de wachtrijen van de achtergrondtaken van OneUptime: de resultaten van de sondes, bereikbaarheidsoproepen, meldingen, workflows en de geplande taken. Elke taak is een rij die wordt geschreven als ze in de wachtrij komt, wordt gewijzigd als een worker haar oppakt en als ze klaar is, en later wordt verwijderd. De schrijfacties van PostgreSQL groeien dus met het aantal controles dat uw monitoren uitvoeren: zet het op een SSD. Elke server die de wachtrijen afwerkt, houdt ook één verbinding open waarop hij van nieuwe taken hoort. Zolang de workers het bijhouden, nemen de wachtrijen weinig ruimte in, omdat elke alleen haar laatste voltooide taken bewaart. Raken ze achter, of werkt geen server een wachtrij af, dan stapelen de taken zich op de schijf van PostgreSQL op tot ze draaien: zie [Wanneer geen server de wachtrijen afwerkt](/docs/self-hosted/architecture#wanneer-geen-server-de-wachtrijen-afwerkt).

Opgeloste incidenten en waarschuwingen blijven tot elk project kiest hoelang het ze bewaart. Om alle projecten aan een limiet te houden, stelt u **Maximaal bewaren** in onder **Admin Dashboard → Instellingen → Server → Gegevensbewaring**: zie [Een limiet voor de hele server](/docs/incidents/settings#een-limiet-voor-de-hele-server).

Met veel replica's van app, workers en sondes kunnen de databaseverbindingen opraken vóór de opslag. Elke pod opent standaard tot 50 verbindingen, en de meegeleverde PostgreSQL staat er 500 toe. Precies daarvoor bevat de chart een optionele connection pooler **PgBouncer** (`pgbouncer.enabled`): zet die aan voor installaties met veel replica's.

## Valkey – cache, tellers en locks

De cachelaag draait [Valkey](https://valkey.io), de BSD-gelicentieerde fork van Redis 7.2, als cache, en voor tellers zoals die van de snelheidslimieten, locks en live-updates. Elke server met het Redis-protocol kan het vervangen, en de dimensionering hieronder geldt in beide gevallen. Het is **geheugengebonden**, en persistentie staat **standaard uit**: het is geen bron van waarheid en kan opnieuw worden opgebouwd. Achtergrondtaken wachten in PostgreSQL, dus een achterstand ervan vult het niet; 2–8 GB geheugen volstaat voor de meeste installaties. De chart geeft het een geheugenlimiet van 4 Gi en begrenst de gegevens op 75% daarvan, 3 GiB (`valkey.maxmemory`), waarna het schrijfacties weigert. Het evictiebeleid is `noeviction`, dus houd het geheugen in de gaten: als het vol is, kan niemand inloggen.

## Rekenkracht van de applicatie

Dimensioneer naast de gegevensopslagen ook de stateless workloads. Totdat u hun `resources` instelt, draait elk met **kleine requests en een geheugenlimiet**: 4 Gi voor de app, elke sonde en haar `browser-runner`, 3 Gi voor de workers en de telemetry writer, en 2 Gi voor de ingress-gateway, zonder CPU-limiet. Wat u in de `resources` van een workload instelt, vervangt dit allemaal, dus stel de requests en de limiet samen in. Elk draait met één replica, behalve de telemetry writer, die er twee heeft.

| Workload | Values-sleutel | Groeit met |
| --- | --- | --- |
| App: dashboard, API en ingestie | `app` | Gebruikers, API-aanroepen en binnenkomende telemetrie |
| Workers, wanneer los van de app | `worker` | Telemetrie en de verwerking van achtergrondjobs |
| Sondes | `probes` | Het aantal actieve monitoren |
| Ingress-gateway | `nginx` | Het aantal verzoeken |
| Telemetry writer, wanneer aangezet | `telemetryWriter` | Niet met de belasting: hij bundelt elke telemetrie-insert in ClickHouse, dus hij wordt gedimensioneerd op wat ClickHouse aankan |

De geheugenlimiet van zijn container (`resources.limits.memory`) is het meeste dat elk daarvan mag gebruiken: Kubernetes beëindigt en herstart er een die meer nodig heeft. Verhoog de limiet om hem meer geheugen te geven. Geen daarvan draait nog op Node.js, dus er is geen heap om in te stellen, en `NODE_OPTIONS` verandert niets.

De chart levert **KEDA** mee, zodat de app, workers, sondes en de globale Runner kunnen schalen op hun wachtrijachterstand. Zet `keda.enabled` aan samen met de eigen `keda.enabled` van elke dienst (bijvoorbeeld `app.keda.enabled`). Met een `scale`-profiel is `keda.enabled` alleen genoeg voor de workers, de kritieke workers, de telemetry writer en de ingestielaag die het profiel draait: hun eigen `keda.enabled` staat standaard niet ingesteld, en `false` houdt er een buiten KEDA. Op een cluster zonder KEDA brengt dezelfde installatie het mee: zie de [KEDA-handleiding](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md) van de chart. Diensten die KEDA niet beheert, kunnen in plaats daarvan een autoscaler op CPU of geheugen gebruiken (`autoscaling`).

U hoeft voor de replica's van de app geen sticky sessions in te stellen. Een pagina opent haar live-updates als één WebSocket: één verzoek, waarna de verbinding bij de app-pod blijft die het beantwoordde. Op een netwerk dat WebSockets blokkeert, valt de browser terug op HTTP long-polling, waarvan alle verzoeken dezelfde app-pod moeten bereiken, en de ingress-gateway houdt ze op één pod: zijn antwoord op het eerste zet de cookie `oneuptime_realtime_route`, die de app-pod noemt die antwoordde, en de latere verzoeken van de pagina gaan naar die pod zolang hij draait. Dat gebeurt via zijn verbindingspools naar de app: met `nginx.upstreamKeepalive.enabled: false` stuurt hij elk verzoek naar een willekeurige app-pod, en werkt long-polling alleen met één app-replica. Als uw eigen ingress-controller de verzoeken in plaats van de gateway naar de app stuurt (`nginx.enabled: false`), stel daar dan cookie-affiniteit in voor `/realtime`.

## Veel monitoren draaien

Elke worker van elke sonde vraagt de app-pods per batch om de monitoren die aan de beurt zijn, en elke monitor die aan de beurt is gaat naar precies één van hen. Alle monitoren die elke minuut controleren, zijn samen aan de beurt aan het begin van elke minuut, dus telt hoe snel de monitoren van een hele minuut worden uitgedeeld. Monitoren die minder vaak controleren, hebben elk hun eigen minuut in hun interval, zodat een minuut er maar een deel van brengt: zie [Wanneer sondes controleren](/docs/monitor/criteria-and-statuses#wanneer-sondes-controleren). De getallen hieronder zijn daarvoor gemeten, met 39.700 monitoren (28.200 elke minuut gecontroleerd en 11.500 elke vijf minuten, allemaal in dezelfde) op één sonde met 20 replica's, waarbij elke databaseopdracht 50 of 100 ms trager was dan op een onbelaste machine, zoals op een drukke database.

### Monitoren in grotere batches uitdelen

Verhoog de ophaallimiet van elke sonde (`monitorFetchLimit` in de Helm-chart, anders `PROBE_MONITOR_FETCH_LIMIT`) van 10 naar 50. Elk verzoek deelt dan vijf keer zoveel monitoren uit voor ongeveer dezelfde kosten. Met drie app-pods en opdrachten die 50 ms trager waren, werden de 28.200 monitoren van elke minuut binnen 19 seconden uitgedeeld, tegenover 44 met een limiet van 10, en de 39.700 die elke vijf minuten aan de beurt zijn binnen 19 seconden, tegenover 57. Een replica van de sonde voert dan tot workers × ophaallimiet controles tegelijk uit, 150 met 3 workers: geef hem daar het geheugen voor, of voeg replica's toe.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### De planningslimiet op de standaardwaarde laten

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) is hoeveel sondeverzoeken elke app-pod tegelijk afhandelt: een vijfde van zijn databasepool, 10 van 50. Elke pod heeft er een eigen, dus app-pods die u toevoegt, brengen de hunne mee. Met alle 39.700 tegelijk aan de beurt en opdrachten die 100 ms trager waren, kreeg één sonde 313 monitoren per seconde van één app-pod, 659 van drie en 763 van zes, en de limiet verhogen naar 20 leverde 7% op. Een sonde alleen mag elke plek van een pod gebruiken, en sondes die concurreren, delen ze eerlijk. Test Monitor-runs hebben 2 eigen plekken, zodat een test een sonde binnen zijn tik van tien seconden bereikt, hoe druk de monitoren ook zijn. Verhoog de limiet alleen als sondeverzoeken steeds op een plek wachten terwijl de database nog ruimte heeft, en verhoog de databasepool van de pod mee.

### Eén sonde of veel

Zet elke monitor op de sondes van waaruit hij moet controleren. Elke monitor die aan de beurt is gaat naar één replica van zijn sonde, hoeveel replica's er ook tegelijk vragen, dus één sonde met veel replica's houdt het net zo goed bij als veel sondes. Als monitoren te laat zijn en geen verzoek op een plek wacht, zijn er te weinig sondes: voeg replica's toe, of laat KEDA elke sonde schalen op de monitoren die aan de beurt zijn.

### Automatisch schalen op waar sondes op wachten

`/metrics/probe-scheduling`, op de poort van de app, telt het beeld van elke app-pod over de laatste minuut op. Schaal de app-pods met KEDA op de `queueDepth` ervan, naast CPU en geheugen, en geef een waarschuwing als monitoren te laat worden uitgedeeld:

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| Veld | Wat het zegt |
| --- | --- |
| `queueDepth` | Sondeverzoeken die nu op een plek wachten, op alle app-pods. Minutenlang boven 0: voeg app-pods toe. |
| `slotWaitP95Ms` | Hoe lang verzoeken op een plek wachtten, op de drukste app-pod. |
| `refusalsPerMinute` | Sondeverzoeken die als bezet zijn beantwoord. |
| `reconnectsAskedPerMinute` | Antwoorden die de verbinding van een sonde vroegen opnieuw te verbinden, zodat haar volgende verzoek naar een andere app-pod kan gaan: een paar per seconde zolang een app-pod achterloopt. Minutenlang boven 0: voeg app-pods toe. |
| `dispatchLagP95Seconds` | Hoe laat monitoren werden uitgedeeld, na het moment waarop hun interval ze aan de beurt maakte. Dicht bij uw kortste interval terwijl geen verzoek wacht: voeg sondereplica's toe. |
| `monitorsLateByAnIntervalPerMinute` | Monitoren die een heel interval te laat werden uitgedeeld: controles die zijn overgeslagen. |
| `monitorTestWaitP95Seconds` | Hoe lang Test Monitor-runs op een sonde wachtten. |

## Startniveaus

Zoek op hoeveel telemetrie u per dag verstuurt en hoe lang u die bewaart, en stel dan het `scale`-profiel en de volumes van die rij in uw Helm-values in. Een volume met "van het profiel" is het volume dat het profiel een nieuwe installatie geeft; stel de andere zelf in, als `clickhouse.persistence.size` en `postgresql.primary.persistence.size`. De [dimensioneringspagina](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md) van de Helm-chart heeft dezelfde tabel, met alles wat elk profiel draait.

| Telemetrie per dag, vóór compressie | Bewaard | `scale` | ClickHouse-volume | PostgreSQL-volume | Pods vragen minstens | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Tot 7 GB | 15 dagen | `small` | 50Gi, van het profiel | 25Gi, van het profiel | 2,0 CPU's, 4,1 GiB | `docker-compose.yml` |
| Tot 7 GB | 30 dagen | `small` | 100Gi | 25Gi, van het profiel | 2,0 CPU's, 4,1 GiB | `docker-compose.yml` |
| Tot 30 GB | 15 dagen | `medium` | 200Gi, van het profiel | 100Gi, van het profiel | 9,9 CPU's, 19,8 GiB | `docker-compose.yml` en `docker-compose.scale.yml` |
| Tot 30 GB | 30 dagen | `medium` | 400Gi | 100Gi, van het profiel | 9,9 CPU's, 19,8 GiB | `docker-compose.yml` en `docker-compose.scale.yml` |
| Tot 30 GB | 90 dagen | `medium` | 1200Gi | 100Gi, van het profiel | 9,9 CPU's, 19,8 GiB | `docker-compose.yml` en `docker-compose.scale.yml` |
| Tot 100 GB | 30 dagen | `large` | 1Ti op elk van 2 shards, van het profiel | 500Gi, van het profiel | 44,3 CPU's, 131,3 GiB | Geen |
| Tot 100 GB | 90 dagen | `large` | 2Ti op elk van 2 shards | 500Gi, van het profiel | 44,3 CPU's, 131,3 GiB | Geen |
| Tot 400 GB | 90 dagen | `petabyte` | 4Ti op elk van 4 shards, van het profiel | 2Ti, van het profiel | 119,0 CPU's, 348,0 GiB | Geen |

De ClickHouse-volumes komen uit de [opslagformule](#opslagformule), niet uit een gemeten installatie: houd uw eigen schijf in de gaten en stel bij, zoals [Meet voordat u zich vastlegt](#meet-voordat-u-zich-vastlegt) zegt. De rijen `large` en `petabyte` hebben op een nieuwe installatie `highAvailability: true` nodig: dat draait ClickHouse op de Altinity-operator, met de shards van het profiel en twee replica's van elk. Hun volumes zijn die van elke replica, ingesteld als `clickhouseOperator.altinity.persistence.size`, en die van PostgreSQL als `postgresOperator.cnpg.persistence.size`.

De verzoeken zijn wat de pods van OneUptime en de ingebouwde databases vragen bij hun kleinste aantal pods, voordat automatisch schalen er pods bij zet. Met `highAvailability` draaien de operators de databases in meer pods, die elk hun eigen verzoek doen: drie PostgreSQL-instanties, twee replica's van elke ClickHouse-shard en drie ClickHouse Keeper-nodes. Docker Compose draait alles op één server en gaat dus tot `medium`, met de bestanden die de rij noemt (zie [Docker Compose](/docs/installation/docker-compose)).

Een profiel dimensioneert alleen nieuwe volumes. Heeft een installatie haar volumes al, stel dan de grotere grootte in en voer `helm upgrade` uit: de chart vergroot elk volume ter plekke, waar de opslagklasse dat toestaat.

Elke pod die telemetrie aanneemt, schrijft die ook naar een log op de eigen schijf van zijn node totdat ClickHouse die heeft opgeslagen. Hebben de nodes kleine of trage schijven, geef dat log dan een volume: zet `telemetryWal.volume` van de chart op `claim`, met een snellere `telemetryWal.storageClass`, of op `memory`. De [configuratiepagina](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log) van de chart vergelijkt ze.

Deze niveaus dimensioneren de backend van OneUptime. De agent die u op elk bewaakt cluster installeert, staat op de pagina [Kubernetes-agent](/docs/telemetry/kubernetes-agent), die ook laat zien hoe u de hoeveelheid verzonden gegevens verkleint.

## Hoge beschikbaarheid

De ingebouwde gegevensopslagen van de chart draaien standaard als **enkele instanties**, onder elk `scale`-profiel. Op een nieuwe installatie maakt `highAvailability: true` PostgreSQL en ClickHouse met één instelling hoog beschikbaar:

| Gegevensopslag | Voor hoge beschikbaarheid |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` draait het op de meegeleverde [CloudNativePG](https://cloudnative-pg.io)-operator (`postgresOperator.cnpg.enabled`) met **3 instanties** (`postgresOperator.cnpg.instances`): een primaire en twee hot standbys, met automatische failover. |
| **ClickHouse** | `highAvailability: true` draait het op de meegeleverde [Altinity](https://github.com/Altinity/clickhouse-operator)-operator (`clickhouseOperator.altinity.enabled`) met **2 of meer replica's per shard** (`clickhouseOperator.altinity.cluster.replicasCount`). De meegeleverde ClickHouse Keeper draait op **3 nodes** voor het quorum. Voeg shards toe (`shardsCount`) zodra de schijf of het geheugen van één node de grens is. |
| **Valkey** | De chart repliceert Valkey niet: de cache blijft één **enkele pod**. Voor een cache met failover laat u OneUptime wijzen naar een eigen Redis of Valkey met Sentinel (`externalValkey.sentinel`), of naar het primaire endpoint van een beheerde dienst (`externalValkey`), geen endpoint in clustermodus. |

> [!WARNING]
> `highAvailability: true` verplaatst geen gegevens. Op een bestaande installatie blijven de databases met één instantie waar ze zijn, en de installatienotities tonen de upgrade die elk ervan naar zijn operator verplaatst, zoals de handleidingen van de chart beschrijven – voor [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) en voor [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md). Zelf een van beide operators aanzetten zou een nieuwe, lege database starten, dus de chart weigert dat totdat de gegevens zijn verplaatst.

## De bewaartermijn en het effect op opslag

De bewaartermijn van telemetrie is een **ClickHouse-TTL in dagen**. Elke editie heeft de standaardwaarde van het project, onder **Projectinstellingen > Telemetrie & APM > Gegevensbewaring** (**Standaardbewaring (dagen)**); als er niets is ingesteld, is dat 15 dagen. De [Enterprise Edition](/docs/self-hosted/enterprise) voegt overschrijvingen toe: per signaal (logs, traces, metrics, profielen), per logernst en tracestatus, en per dienst of resource.

Logs, metrics, traces, uitzonderingen en profielen worden per dag verwijderd, om de eerste middernacht (servertijd van ClickHouse) nadat hun bewaartermijn afloopt; zo hoeft ClickHouse niet elke dag ervan om de paar uur te herschrijven terwijl die verloopt. Elke bewaartermijn loopt op zichzelf af: traces met fouten die 90 dagen worden bewaard, houden de rest van de traces van hun dag niet op schijf. Vlak voor middernacht staat er nog tot een dag meer dan het bewaarvenster op schijf: dimensioneer logs, metrics, traces, uitzonderingen en profielen voor **bewaardagen + 1**.

Omdat de bewaartermijn de opslag van ClickHouse vermenigvuldigt, bepaalt u die voordat u de schijf dimensioneert. Om oudere telemetrie op goedkopere opslag te bewaren, kan de Helm-chart die naar een eigen S3-, GCS- of Azure-bucket verplaatsen naarmate ClickHouse zijn volume vult: zie [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Voor een compliance-bewaartermijn van meerdere jaren verlengt u het bewaarvenster en dimensioneert u de opslag van ClickHouse, of de bucket ervan, daarop, of exporteert u naar een extern archief naar keuze.

## Meet voordat u zich vastlegt

Het telemetrievolume varieert enorm met de uitgebreidheid van applicatielogs, het aantal namespaces, het scrape-interval en of er ergens DEBUG-logging aanstaat. Zie de niveaus hierboven als vertrekpunten: **verzamel minstens vier weken gegevens uit uw omgeving**, meet de werkelijke GB per dag voor elk signaal, en dimensioneer daarna bewaartermijn en opslag op basis van echte gegevens.

Zodra OneUptime draait, meet **Admin Dashboard → OneUptime-gezondheid → Capaciteit** dit voor u, onder **Capaciteitsplan**. Het telt de telemetrie op die elk van de afgelopen 30 dagen innam, berekent waar de schijf van ClickHouse stabiliseert, en leest de capaciteitscontroles. De niveaus hierboven zeggen waar u begint, niet hoeveel een profiel ten hoogste aankan. Het plan volgt ze alleen waar geen profiel is gekozen; het noemt een groter profiel zodra er op de server iets krap is: een limiet is bijna bereikt, of telemetrie wordt geweigerd omdat die sneller binnenkomt dan ClickHouse die opslaat. Het zegt wat het heeft gemeten en over welke dagen, en toont de wijziging: op Kubernetes een `helm upgrade` die `scale` instelt en, wanneer het volume van ClickHouse geen ruimte heeft voor de helft meer dan waar zijn gegevens stabiliseren, de grootte van het volume; op Docker Compose de regels voor `config.env` die u vóór `npm start` toevoegt.

## Volgende stappen

:::cards
- [Docker Compose](/docs/installation/docker-compose): Vereisten voor een installatie op één server.
- [Architectuur van een zelf gehoste installatie](/docs/self-hosted/architecture): Hoe de componenten samenwerken.
- [Kubernetes-agent](/docs/telemetry/kubernetes-agent): De collector die de telemetrie van een cluster verstuurt.
- [Enterprise Edition](/docs/self-hosted/enterprise): Overschrijvingen van de bewaartermijn en de andere Enterprise-functies.
:::
