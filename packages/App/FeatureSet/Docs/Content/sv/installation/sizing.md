# Dimensionering och kapacitetsplanering

Planera CPU, minne och disk för en egenvärdad OneUptime på Kubernetes med [Helm-charten](https://artifacthub.io/packages/helm/oneuptime/oneuptime). Dimensionera de tre datalagren – **ClickHouse**, **PostgreSQL** och **Valkey** – och applikationen var för sig, börja från en av nivåerna nedan och justera när du har riktiga siffror.

> [!IMPORTANT]
> Chartens standardvärden är ingen produktionsdimensionering. Utan en `scale`-profil begär tjänsterna den kör **lite CPU och minne**, omkring 2 CPU:er och 4 GiB totalt, och PostgreSQL och ClickHouse får ingen minnesgräns och små volymer på **25 Gi**, så att charten går att installera på alla kluster. För allt utöver ett test sätter du den `scale`-profil och de volymer som [startnivåerna](#startnivåer) anger för din telemetri.

Kör du i stället Docker Compose-installationen på en enda server? Den är enklare att dimensionera: se [kraven](/docs/installation/docker-compose#krav) (16 GB minne, 8 kärnor och 400 GB disk rekommenderas).

:::cards
- [Vad som får varje datalager att växa](#vad-som-får-varje-datalager-att-växa): Tre lager som växer med tre olika saker.
- [Startnivåer](#startnivåer): `scale`-profilen och volymerna för din telemetri.
- [Hög tillgänglighet](#hög-tillgänglighet): Repliker och failover för varje datalager.
- [Lagringstid](#lagringstid-och-hur-den-påverkar-lagringen): Inställningen som multiplicerar din disk.
:::

## Dimensionera din installation

:::steps
1. Ta reda på hur mycket telemetri du skickar: antal GB loggar, mätvärden och traces per dag. Mät det på en liten installation om du kan.
2. Bestäm hur många dagar du ska behålla det. Lagringstiden multiplicerar ClickHouse-disken (se [Lagringstid](#lagringstid-och-hur-den-påverkar-lagringen)).
3. Räkna ut ClickHouse-disken med [lagringsformeln](#lagringsformel), och sedan PostgreSQL och Valkey utifrån deras egna avsnitt.
4. Hitta din telemetri och lagringstid i [startnivåerna](#startnivåer), och sätt `scale`-profilen och de volymer den anger i dina Helm-values.
5. Slå på [hög tillgänglighet](#hög-tillgänglighet) för de datalager som behöver det, följ sedan den faktiska användningen och justera.
:::

## Vad som får varje datalager att växa

OneUptime behöver tre datalager i produktion. Vart och ett växer med något olika, så dimensionera dem oberoende av varandra.

```mermaid title="Vad varje datalager växer med"
flowchart TB
    Tel["Loggar,<br/>mätvärden, traces"] -->|"intagshastighet<br/>× lagringstid"| CH[("ClickHouse")]
    State["Monitorer,<br/>incidenter,<br/>användare,<br/>jobbköer"] -->|"antal objekt,<br/>historik<br/>och jobb"| PG[("PostgreSQL")]
    Work["Cache, räknare,<br/>lås"] -->|"aktivitet"| VK[("Valkey")]
```

| Datalager | Vad det lagrar | Vad som avgör storleken |
| --- | --- | --- |
| **ClickHouse** | All telemetri – loggar, mätvärden, traces, undantag, profiler | Telemetri: **intagshastighet × lagringstid**. Det är ~95 % av din lagring och den största kostnaden. |
| **PostgreSQL** | Konfiguration och tillstånd – monitorer, incidenter, larm, användare, team, projekt, arbetsflöden, statussidor, dashboards. Bakgrundsjobbens köer | **Antal objekt och historik**, inte telemetrivolymen. Växer långsamt. Skrivningarna växer med jobben. |
| **Valkey** | Cache, räknare, lås och liveuppdateringar | **Aktivitet**: samtidiga förfrågningar, inloggningar och öppna sidor. Minnesbundet och blygsamt. Ingen auktoritativ datakälla. |

OneUptime behöver aldrig objektlagring (S3, MinIO) för att köra. Med Helm-charten kan ClickHouse behålla äldre telemetri i en S3-, GCS- eller Azure-bucket som du äger, som sin kalla nivå: se [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Säkerhetskopior till objektlagring behöver också en bucket: pluginet Barman Cloud för CloudNativePG, eller [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) för ClickHouse. Chartens egen CloudNativePG-säkerhetskopia (`postgresOperator.cnpg.backup`) tar volym-snapshots och behöver ingen objektlagring. CloudNativePG tar aldrig bort gamla snapshots: rensa dem själv, annars fortsätter de att växa.

## ClickHouse – den största faktorn

Nästan all din lagring och en stor del av ditt minne går till ClickHouse, eftersom varje loggrad, varje mätpunkt, varje trace-span och varje undantag finns där.

### Lagringsformel

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

Den extra dagen ligger på disken före varje midnattsradering (se [Lagringstid](#lagringstid-och-hur-den-påverkar-lagringen)). Komprimeringen beror på signalen; [startnivåerna](#startnivåer) räknar med 3, en blandning av loggar och mätvärden:

| Signal | Typisk komprimering | Vad som ändrar den |
| --- | --- | --- |
| Loggar | Ungefär 5:1 | Loggar komprimeras bra. |
| Mätvärden | Ungefär 2:1 | Hög **kardinalitet** på etiketter blåser upp disk och minne snabbare än den råa volymen. Håll etiketternas kardinalitet låg. |
| Traces | Mittemellan | Span-attributen du skickar. |

### Räkneexempel

En flotta på **10 kluster**, vart och ett med ungefär 10 noder och 100 poddar som loggar på INFO-nivå, producerar ungefär **50–150 GB råa loggar per kluster på 30 dagar** (ungefär 1,7–5 GB per dag och kluster). För hela flottan, med mätvärden och traces tillagda och efter komprimering, budgetera ungefär **5–15 GB komprimerad telemetri per dag**.

| Lagringstid | En replik | 2 repliker + 30 % marginal |
| --- | --- | --- |
| 30 dagar | ~150–450 GB | **~0,4–1,2 TB** |
| 90 dagar | ~0,45–1,35 TB | **~1,2–3,5 TB** |

Lagringen växer **linjärt med lagringstiden**: ett fönster på 90 dagar kostar ungefär tre gånger så mycket som ett på 30.

När servern körs visar **Admin Dashboard → OneUptime-hälsa → Kapacitet** hur full ClickHouses disk är, dess senaste 30 dagar och när den blir full, och huvudadministratörerna får ett e-postmeddelande vid 80 %, eller när den beräknas bli full inom 14 dagar, och igen vid 90 %. Se [ClickHouse-disk](/docs/self-hosted/clickhouse-disk).

### Minne och disktyp

- **Använd NVMe eller SSD.** Telemetri är skrivtung med skurar av aggregeringsläsningar; ClickHouse har det svårt på roterande diskar.
- **Ge ClickHouse rikligt med minne.** Aggregeringsfrågor kräver mycket minne. Som tumregel dimensionerar du minnet till 25–50 % av dina *heta* (nyligen efterfrågade) komprimerade data, med ett praktiskt golv på 16 GB för varje riktig produktionsflotta.
- **Håll koll på mätvärdenas kardinalitet.** Den är den enskilt största hävstången för både minne och disk i ClickHouse. Inför etikettkonventioner med låg kardinalitet där du samlar in mätvärden, och följ antalet aktiva serier.

## PostgreSQL – konfiguration och tillstånd

PostgreSQL lagrar din konfiguration och ditt driftstillstånd, inte telemetri, så det växer långsamt och förblir litet bredvid ClickHouse. Även stora installationer ligger oftast på några tiotal GB. Standardvolymen på **25 Gi** räcker för små installationer; planera 50–100 GB för större, med utrymme för historiken över incidenter och larm.

Det innehåller också köerna för OneUptimes bakgrundsjobb: sondernas resultat, jourutlarmningar, aviseringar, arbetsflöden och de schemalagda jobben. Varje jobb är en rad som skrivs när det köas, ändras när en arbetare tar det och när det är klart, och tas bort senare. PostgreSQLs skrivningar växer därför med hur många kontroller dina monitorer kör: lägg det på en SSD. Varje server som arbetar med köerna håller också en anslutning öppen, där den får veta om nya jobb. Så länge arbetarna hinner med tar köerna lite plats, eftersom var och en bara behåller sina senaste avslutade jobb. När de hamnar efter, eller ingen server arbetar med en kö, samlas dess jobb på PostgreSQLs disk tills de körs: se [När ingen server arbetar med köerna](/docs/self-hosted/architecture#när-ingen-server-arbetar-med-köerna).

Lösta incidenter och larm finns kvar tills varje projekt väljer hur länge de ska sparas. För att hålla alla projekt inom en gräns ställer du in **Behåll i högst** under **Admin Dashboard → Inställningar → Server → Databevarande**: se [En gräns för hela servern](/docs/incidents/settings#en-gräns-för-hela-servern).

Med många repliker av app, workers och sonder kan databasanslutningarna ta slut före lagringen. Varje podd öppnar som standard upp till 50 anslutningar, och den medföljande PostgreSQL tillåter 500. Just därför innehåller charten en valfri connection pooler, **PgBouncer** (`pgbouncer.enabled`): slå på den för installationer med många repliker.

## Valkey – cache, räknare och lås

Cachelagret kör [Valkey](https://valkey.io), den BSD-licensierade forken av Redis 7.2, som cache och för räknare som dem för hastighetsgränserna, lås och liveuppdateringar. Vilken server som helst med Redis-protokollet kan ersätta det, och dimensioneringen nedan gäller i båda fallen. Det är **minnesbundet**, och persistens är **avstängd som standard**: det är ingen auktoritativ datakälla och kan byggas upp igen. Bakgrundsjobb väntar i PostgreSQL, så en eftersläpning av dem fyller det inte; 2–8 GB minne räcker för de flesta installationer. Charten ger det en minnesgräns på 4 Gi och begränsar dess data till 75 % av den, 3 GiB (`valkey.maxmemory`), där det avvisar skrivningar. Dess eviction-policy är `noeviction`, så håll ett öga på minnet: när det är fullt kan ingen logga in.

## Applikationens beräkningskraft

Utöver datalagren dimensionerar du de tillståndslösa arbetslasterna. Tills du sätter deras `resources` körs var och en med **små requests och en minnesgräns**: 4 Gi för appen, varje sond och dess `browser-runner`, 3 Gi för workerna och telemetry writern och 2 Gi för ingress-gatewayen, utan CPU-gräns. Det du sätter i en arbetslasts `resources` ersätter allt detta, så sätt dess requests och gräns tillsammans. Var och en körs med en replik, utom telemetry writern, som har två.

| Arbetslast | Values-nyckel | Växer med |
| --- | --- | --- |
| App: dashboard, API och intag | `app` | Användare, API-anrop och inkommande telemetri |
| Workers, när de är skilda från appen | `worker` | Telemetri och bearbetning av bakgrundsjobb |
| Sonder | `probes` | Antalet aktiva monitorer |
| Ingress-gateway | `nginx` | Mängden förfrågningar |
| Telemetry writer, när den är påslagen | `telemetryWriter` | Inte med lasten: den samlar varje telemetri-insert i ClickHouse, så den dimensioneras efter vad ClickHouse klarar |

Minnesgränsen för dess container (`resources.limits.memory`) är det mesta var och en får använda: Kubernetes avslutar den som behöver mer och startar om den. Höj gränsen för att ge den mer minne. Ingen av dem kör Node.js längre, så det finns ingen heap att anpassa, och `NODE_OPTIONS` ändrar ingenting.

Charten innehåller **KEDA**, så att appen, workers, sonder och den globala Runnern kan skala efter sin köeftersläpning. Slå på `keda.enabled` tillsammans med varje tjänsts egen `keda.enabled` (till exempel `app.keda.enabled`). Med en `scale`-profil räcker `keda.enabled` ensamt för de workers, de kritiska workers, den telemetry writer och det intagslager som profilen kör: deras egen `keda.enabled` är inte satt från början, och `false` håller en av dem utanför KEDA. På ett kluster som ännu inte har KEDA tar samma installation med det: se chartens [KEDA-guide](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md). Tjänster som KEDA inte hanterar kan i stället använda en autoskalare baserad på CPU eller minne (`autoscaling`).

Du behöver inte ställa in sticky sessions för appens repliker. En sida öppnar sina liveuppdateringar som en enda WebSocket: en förfrågan, varefter anslutningen stannar hos den app-podd som svarade. I ett nätverk som blockerar WebSockets faller webbläsaren tillbaka på HTTP long-polling, där alla förfrågningar måste nå samma app-podd, och ingress-gatewayen håller dem på en: dess svar på den första sätter cookien `oneuptime_realtime_route`, som anger den app-podd som svarade, och sidans senare förfrågningar går till den podden så länge den körs. Det sker genom dess anslutningspooler till appen: med `nginx.upstreamKeepalive.enabled: false` skickar den varje förfrågan till vilken app-podd som helst, och long-polling fungerar bara med en app-replik. Om din egen ingress controller skickar förfrågningarna till appen i gatewayens ställe (`nginx.enabled: false`), ge `/realtime` cookie-affinitet där.

## Kör många monitorer

Varje worker i varje sond ber app-poddarna om de monitorer som ska kontrolleras, en omgång i taget, och varje monitor som ska kontrolleras går till exakt en av dem. Alla monitorer som kontrolleras varje minut ska kontrolleras samtidigt i början av varje minut, så det som räknas är hur snabbt en hel minuts monitorer delas ut. De som kontrolleras mer sällan har var sin egen minut i sitt intervall, så en minut innehåller bara en del av dem: se [När sonder kontrollerar](/docs/monitor/criteria-and-statuses#när-sonder-kontrollerar). Siffrorna nedan mättes före det, med 39 700 monitorer (28 200 kontrollerade varje minut och 11 500 var femte minut, alla i samma) på en sond med 20 repliker, där varje databasfråga var 50 eller 100 ms långsammare än på en obelastad maskin, som på en upptagen databas.

### Dela ut monitorer i större omgångar

Höj hämtgränsen för varje sond (`monitorFetchLimit` i Helm-chartet, annars `PROBE_MONITOR_FETCH_LIMIT`) från 10 till 50. Varje förfrågan delar då ut fem gånger så många monitorer till ungefär samma kostnad. Med tre app-poddar och frågor som var 50 ms långsammare delades varje minuts 28 200 monitorer ut inom 19 sekunder mot 44 med en gräns på 10, och de 39 700 som ska kontrolleras var femte minut inom 19 sekunder mot 57. En replik av sonden kör då upp till workers × hämtgräns kontroller samtidigt, 150 med 3 workers: ge den minnet för det, eller lägg till repliker.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### Låt schemaläggningsgränsen stå kvar på standardvärdet

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) är hur många sondförfrågningar varje app-podd kör samtidigt: en femtedel av dess databaspool, 10 av 50. Varje podd har sin egen, så app-poddar som du lägger till har med sig sin. Med alla 39 700 redo att kontrolleras samtidigt och frågor som var 100 ms långsammare fick en sond 313 monitorer per sekund från en app-podd, 659 från tre och 763 från sex, och att höja gränsen till 20 gav 7 % mer. En sond ensam får använda varje plats i en podd, och sonder som konkurrerar delar dem rättvist. Test Monitor-körningar har 2 egna platser, så ett test når en sond inom dess tick på tio sekunder, hur upptagna monitorerna än är. Höj gränsen bara om sondförfrågningar gång på gång väntar på en plats medan databasen har kapacitet över, och höj poddens databaspool samtidigt.

### En sond eller många

Lägg varje monitor på de sonder som den behöver kontrollera från. Varje monitor som ska kontrolleras går till en replik av sin sond, hur många repliker som än frågar samtidigt, så en sond med många repliker hänger med lika bra som många sonder. När monitorer är försenade och ingen förfrågan väntar på en plats räcker sonderna inte till: lägg till repliker, eller låt KEDA skala varje sond efter de monitorer som den har att kontrollera.

### Skala automatiskt efter det som sonderna väntar på

`/metrics/probe-scheduling` på appens port lägger ihop varje app-podds bild av den senaste minuten. Skala app-poddarna med KEDA efter dess `queueDepth`, vid sidan av CPU och minne, och larma när monitorer delas ut för sent:

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| Fält | Vad det säger |
| --- | --- |
| `queueDepth` | Sondförfrågningar som väntar på en plats just nu, på alla app-poddar. Över 0 i flera minuter: lägg till app-poddar. |
| `slotWaitP95Ms` | Hur länge förfrågningar väntade på en plats, på den mest upptagna app-podden. |
| `refusalsPerMinute` | Sondförfrågningar som fick svar om att servern var upptagen. |
| `reconnectsAskedPerMinute` | Svar som bad en sonds anslutning att ansluta igen, så att dess nästa förfrågan kan gå till en annan app-podd: några få i sekunden medan en app-podd ligger efter. Över 0 i flera minuter: lägg till app-poddar. |
| `dispatchLagP95Seconds` | Hur sent monitorer delades ut efter den tidpunkt då deras intervall gjorde dem redo att kontrolleras. Nära ditt kortaste intervall medan ingen förfrågan väntar: lägg till sondrepliker. |
| `monitorsLateByAnIntervalPerMinute` | Monitorer som delades ut ett helt intervall för sent: kontroller som hoppades över. |
| `monitorTestWaitP95Seconds` | Hur länge Test Monitor-körningar väntade på en sond. |

## Startnivåer

Ta reda på hur mycket telemetri du skickar per dag och hur länge du behåller den, och sätt sedan radens `scale`-profil och volymer i dina Helm-values. En volym som är märkt ”profilens” är den som profilen ger en ny installation; de andra sätter du själv, som `clickhouse.persistence.size` och `postgresql.primary.persistence.size`. Helm-chartens [dimensioneringssida](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md) har samma tabell, med allt som varje profil kör.

| Telemetri per dag, före komprimering | Sparas i | `scale` | ClickHouse-volym | PostgreSQL-volym | Poddar begär minst | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Upp till 7 GB | 15 dagar | `small` | 50Gi, profilens | 25Gi, profilens | 2,0 CPU:er, 4,1 GiB | `docker-compose.yml` |
| Upp till 7 GB | 30 dagar | `small` | 100Gi | 25Gi, profilens | 2,0 CPU:er, 4,1 GiB | `docker-compose.yml` |
| Upp till 30 GB | 15 dagar | `medium` | 200Gi, profilens | 100Gi, profilens | 9,9 CPU:er, 19,8 GiB | `docker-compose.yml` och `docker-compose.scale.yml` |
| Upp till 30 GB | 30 dagar | `medium` | 400Gi | 100Gi, profilens | 9,9 CPU:er, 19,8 GiB | `docker-compose.yml` och `docker-compose.scale.yml` |
| Upp till 30 GB | 90 dagar | `medium` | 1200Gi | 100Gi, profilens | 9,9 CPU:er, 19,8 GiB | `docker-compose.yml` och `docker-compose.scale.yml` |
| Upp till 100 GB | 30 dagar | `large` | 1Ti på var och en av 2 shards, profilens | 500Gi, profilens | 44,3 CPU:er, 131,3 GiB | Ingen |
| Upp till 100 GB | 90 dagar | `large` | 2Ti på var och en av 2 shards | 500Gi, profilens | 44,3 CPU:er, 131,3 GiB | Ingen |
| Upp till 400 GB | 90 dagar | `petabyte` | 4Ti på var och en av 4 shards, profilens | 2Ti, profilens | 119,0 CPU:er, 348,0 GiB | Ingen |

ClickHouse-volymerna kommer från [lagringsformeln](#lagringsformel), inte från en uppmätt installation: följ din egen disk och justera, som [Mät innan du bestämmer dig](#mät-innan-du-bestämmer-dig) säger. Raderna `large` och `petabyte` kräver `highAvailability: true` på en ny installation: då körs ClickHouse på Altinity-operatorn, med profilens shards och två repliker av var och en. Deras volymer gäller varje replik, satta som `clickhouseOperator.altinity.persistence.size`, och PostgreSQL:s som `postgresOperator.cnpg.persistence.size`.

Begärandena är vad OneUptimes poddar och de inbyggda databaserna begär vid sitt minsta antal poddar, innan autoskalning lägger till några. Med `highAvailability` kör operatorerna databaserna i fler poddar, som var och en begär sitt eget: tre PostgreSQL-instanser, två repliker av varje ClickHouse-shard och tre ClickHouse Keeper-noder. Docker Compose kör allt på en server, så den går upp till `medium`, med filerna som raden anger (se [Docker Compose](/docs/installation/docker-compose)).

En profil dimensionerar bara nya volymer. För en installation som redan har sina volymer sätter du den större storleken och kör `helm upgrade`: charten utökar varje volym på plats, där dess lagringsklass tillåter det.

Varje pod som tar emot telemetri skriver den också till en logg på nodens egen disk tills ClickHouse har lagrat den. Har noderna små eller långsamma diskar, ge den loggen en volym: sätt chartens `telemetryWal.volume` till `claim`, med en snabbare `telemetryWal.storageClass`, eller till `memory`. Chartens [konfigurationssida](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log) jämför dem.

Dessa nivåer dimensionerar OneUptimes backend. Agenten du installerar på varje övervakat kluster beskrivs på sidan [Kubernetes-agent](/docs/telemetry/kubernetes-agent), som också visar hur du minskar den datamängd den skickar.

## Hög tillgänglighet

Chartens inbyggda datalager körs som standard som **enskilda instanser**, under varje `scale`-profil. På en ny installation gör `highAvailability: true` PostgreSQL och ClickHouse högtillgängliga med en enda inställning:

| Datalager | För hög tillgänglighet |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` kör det på den medföljande [CloudNativePG](https://cloudnative-pg.io)-operatorn (`postgresOperator.cnpg.enabled`) med **3 instanser** (`postgresOperator.cnpg.instances`): en primär och två hot standbys, med automatisk failover. |
| **ClickHouse** | `highAvailability: true` kör det på den medföljande [Altinity](https://github.com/Altinity/clickhouse-operator)-operatorn (`clickhouseOperator.altinity.enabled`) med **2 eller fler repliker per shard** (`clickhouseOperator.altinity.cluster.replicasCount`). Dess medföljande ClickHouse Keeper körs på **3 noder** för kvorum. Lägg till shards (`shardsCount`) när en nods disk eller minne blir gränsen. |
| **Valkey** | Chartet replikerar inte Valkey: cachen förblir en **enda pod**. För en cache som kan växla över pekar du OneUptime mot en egen Redis eller Valkey med Sentinel (`externalValkey.sentinel`), eller mot en hanterad tjänsts primära endpoint (`externalValkey`), inte en i klusterläge. |

> [!WARNING]
> `highAvailability: true` flyttar inga data. På en befintlig installation stannar de enskilda instansernas databaser där de är, och installationsanteckningarna skriver ut den uppgradering som flyttar var och en till sin operator, så som chartens guider beskriver – för [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) och för [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md). Att själv slå på någon av operatorerna skulle starta en ny, tom databas, så charten vägrar det tills data har flyttats.

## Lagringstid och hur den påverkar lagringen

Lagringstiden för telemetri är en **ClickHouse-TTL räknad i dagar**. Varje utgåva har projektets standard under **Projektinställningar > Telemetri och APM > Datalagring** (**Standardlagring (dagar)**); när inget är satt är den 15 dagar. [Enterprise Edition](/docs/self-hosted/enterprise) lägger till åsidosättningar: per signal (loggar, traces, mätvärden, profiler), per loggallvarlighet och trace-status, och per tjänst eller resurs.

Loggar, mätvärden, traces, undantag och profiler tas bort en dag i taget, vid den första midnatten (ClickHouse-serverns tid) efter att deras lagringstid har gått ut, vilket besparar ClickHouse att skriva om varje dag av dem med några timmars mellanrum medan den löper ut. Varje lagringstid går ut för sig: traces med fel som sparas i 90 dagar håller inte kvar resten av samma dags traces på disken. Strax före midnatt ligger fortfarande upp till en dag mer än lagringsfönstret kvar på disken: dimensionera loggar, mätvärden, traces, undantag och profiler för **lagringsdagar + 1**.

Eftersom lagringstiden multiplicerar ClickHouse-lagringen bestämmer du den innan du dimensionerar disken. För att behålla äldre telemetri på billigare lagring kan Helm-charten flytta den till en S3-, GCS- eller Azure-bucket som du äger när ClickHouse fyller sin volym: se [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). För flerårig lagring av efterlevnadsskäl förlänger du lagringsfönstret och dimensionerar ClickHouse-lagringen, eller dess bucket, därefter, eller exporterar till ett externt arkiv som du väljer själv.

## Mät innan du bestämmer dig

Telemetrivolymen varierar enormt med hur utförliga applikationsloggarna är, antalet namespaces, scrape-intervallet och om DEBUG-loggning är påslagen någonstans. Se nivåerna ovan som utgångspunkter: **samla in från din miljö i minst fyra veckor**, mät de faktiska GB per dag för varje signal och dimensionera sedan lagringstid och lagring utifrån riktiga data.

När OneUptime körs mäter **Admin Dashboard → OneUptime-hälsa → Kapacitet** det här åt dig, under **Kapacitetsplan**. Den summerar telemetrin som var och en av de senaste 30 dagarna tog, räknar ut var ClickHouses disk stannar och läser kapacitetskontrollerna. Nivåerna ovan säger var du ska börja, inte hur mycket en profil klarar som mest. Planen går bara efter dem där ingen profil är vald; den anger en större när något på servern är knappt: en gräns är nästan nådd, eller telemetri avvisas för att den kommer in snabbare än ClickHouse sparar den. Den säger vad den mätte och över vilka dagar, och skriver ut ändringen: på Kubernetes en `helm upgrade` som sätter `scale` och, när ClickHouses volym inte har plats för hälften till av det som dess data stannar på, volymens storlek; på Docker Compose de rader i `config.env` som ska läggas till före `npm start`.

## Nästa steg

:::cards
- [Docker Compose](/docs/installation/docker-compose): Krav för en installation på en enda server.
- [Egenvärdad arkitektur](/docs/self-hosted/architecture): Hur komponenterna hänger ihop.
- [Kubernetes-agent](/docs/telemetry/kubernetes-agent): Collectorn som skickar ett klusters telemetri.
- [Enterprise Edition](/docs/self-hosted/enterprise): Åsidosättningar av lagringstid och de andra Enterprise-funktionerna.
:::
