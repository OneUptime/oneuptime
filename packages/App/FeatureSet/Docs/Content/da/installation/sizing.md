# Dimensionering og kapacitetsplanlægning

Planlæg CPU, hukommelse og disk til en selvhostet OneUptime på Kubernetes med [Helm-chartet](https://artifacthub.io/packages/helm/oneuptime/oneuptime). Dimensionér de tre datalagre – **ClickHouse**, **PostgreSQL** og **Valkey** – og applikationen hver for sig, start fra et af niveauerne nedenfor, og justér, når du har rigtige tal.

> [!IMPORTANT]
> Chartets standardværdier er ikke en produktionsdimensionering. Uden en `scale`-profil beder de tjenester, det kører, om **lidt CPU og hukommelse**, omkring 2 CPU'er og 4 GiB i alt, og PostgreSQL og ClickHouse får ingen hukommelsesgrænse og små volumener på **25 Gi**, så chartet kan installeres på ethvert cluster. Til alt ud over en prøve skal du sætte den `scale`-profil og de volumener, [startniveauerne](#startniveauer) giver for din telemetri.

Kører du i stedet Docker Compose-installationen på en enkelt server? Den er enklere at dimensionere: Se [kravene](/docs/installation/docker-compose#krav) (16 GB hukommelse, 8 kerner og 400 GB disk anbefales).

:::cards
- [Hvad der får hvert datalager til at vokse](#hvad-der-får-hvert-datalager-til-at-vokse): Tre lagre, der vokser med tre forskellige ting.
- [Startniveauer](#startniveauer): Profilen `scale` og volumenerne til din telemetri.
- [Høj tilgængelighed](#høj-tilgængelighed): Replikaer og failover for hvert datalager.
- [Opbevaring](#opbevaring-og-hvordan-den-påvirker-lageret): Indstillingen, der ganger din disk.
:::

## Dimensionér din installation

:::steps
1. Find ud af, hvor meget telemetri du sender: antal GB logs, metrikker og traces om dagen. Mål det på en lille installation, hvis du kan.
2. Beslut, hvor mange dage du vil gemme det. Opbevaringen ganger ClickHouses disk (se [Opbevaring](#opbevaring-og-hvordan-den-påvirker-lageret)).
3. Beregn ClickHouses disk med [lagerformlen](#lagerformel) og derefter PostgreSQL's og Valkeys ud fra deres egne afsnit.
4. Find din telemetri og opbevaring i [startniveauerne](#startniveauer), og sæt den `scale`-profil og de volumener, den giver, i dine Helm-values.
5. Slå [høj tilgængelighed](#høj-tilgængelighed) til for de datalagre, der har brug for det, og følg så det faktiske forbrug og justér.
:::

## Hvad der får hvert datalager til at vokse

OneUptime skal bruge tre datalagre i produktion. Hvert vokser med noget forskelligt, så dimensionér dem uafhængigt af hinanden.

```mermaid title="Hvad hvert datalager vokser med"
flowchart TB
    Tel["Logs, metrikker,<br/>traces"] -->|"indtagelseshastighed<br/>× opbevaring"| CH[("ClickHouse")]
    State["Monitorer,<br/>hændelser,<br/>brugere,<br/>jobkøer"] -->|"antal objekter,<br/>historik<br/>og job"| PG[("PostgreSQL")]
    Work["Cache, tællere,<br/>låse"] -->|"aktivitet"| VK[("Valkey")]
```

| Datalager | Hvad det gemmer | Hvad der bestemmer størrelsen |
| --- | --- | --- |
| **ClickHouse** | Al telemetri – logs, metrikker, traces, exceptions, profiler | Telemetri: **indtagelseshastighed × opbevaring**. Det er ~95 % af dit lager og den største omkostning. |
| **PostgreSQL** | Konfiguration og tilstand – monitorer, hændelser, advarsler, brugere, teams, projekter, arbejdsgange, statussider, dashboards. Baggrundsjobbenes køer | **Antal objekter og historik**, ikke telemetrimængden. Vokser langsomt. Dets skrivninger vokser med jobbene. |
| **Valkey** | Cache, tællere, låse og liveopdateringer | **Aktivitet**: samtidige anmodninger, logins og åbne sider. Hukommelsesbundet og beskedent. Ikke en autoritativ datakilde. |

OneUptime har aldrig brug for objektlager (S3, MinIO) for at køre. Med Helm-chartet kan ClickHouse opbevare ældre telemetri i en S3-, GCS- eller Azure-bucket, du selv har, som sit kolde lag: se [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Backups til objektlager kræver også en bucket: Barman Cloud-pluginet til CloudNativePG eller [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) til ClickHouse. Chartets egen CloudNativePG-backup (`postgresOperator.cnpg.backup`) tager volumen-snapshots og kræver intet objektlager. CloudNativePG sletter aldrig gamle snapshots: Ryd selv op i dem, ellers bliver de ved med at vokse.

## ClickHouse – den største faktor

Næsten hele dit lager og en stor del af din hukommelse går til ClickHouse, fordi hver loglinje, hvert metrikpunkt, hvert trace-span og hver exception ligger der.

### Lagerformel

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

Den ekstra dag ligger på disken før hver midnats sletning (se [Opbevaring](#opbevaring-og-hvordan-den-påvirker-lageret)). Komprimeringen afhænger af signalet; [startniveauerne](#startniveauer) regner med 3, en blanding af logs og metrikker:

| Signal | Typisk komprimering | Hvad der ændrer den |
| --- | --- | --- |
| Logs | Cirka 5:1 | Logs komprimeres godt. |
| Metrikker | Cirka 2:1 | Høj **kardinalitet** af labels puster disk og hukommelse hurtigere op end den rå mængde. Hold kardinaliteten af labels lav. |
| Traces | Midt imellem | De span-attributter, du sender. |

### Regneeksempel

En flåde på **10 clustere**, hver med cirka 10 noder og 100 pods, der logger på INFO-niveau, producerer groft regnet **50–150 GB rå logs pr. cluster over 30 dage** (cirka 1,7–5 GB om dagen pr. cluster). For hele flåden, med metrikker og traces lagt til og efter komprimering, så budgettér med groft regnet **5–15 GB komprimeret telemetri om dagen**.

| Opbevaring | Én replika | 2 replikaer + 30 % reserve |
| --- | --- | --- |
| 30 dage | ~150–450 GB | **~0,4–1,2 TB** |
| 90 dage | ~0,45–1,35 TB | **~1,2–3,5 TB** |

Lageret vokser **lineært med opbevaringen**: Et vindue på 90 dage koster cirka tre gange så meget som et på 30.

Når serveren kører, viser **Admin Dashboard → OneUptime-tilstand → Kapacitet**, hvor fuld ClickHouses disk er, dens seneste 30 dage, og hvornår den bliver fuld, og masteradministratorerne får en e-mail ved 80 %, eller så snart den forventes at blive fuld inden for 14 dage, og igen ved 90 %. Se [ClickHouse-disk](/docs/self-hosted/clickhouse-disk).

### Hukommelse og disktype

- **Brug NVMe eller SSD.** Telemetri er skrivetung med udbrud af aggregeringslæsninger; ClickHouse har det svært på roterende diske.
- **Giv ClickHouse rigeligt med hukommelse.** Aggregeringsforespørgsler bruger meget hukommelse. Som tommelfingerregel dimensionerer du hukommelsen til 25–50 % af dine *varme* (nyligt forespurgte) komprimerede data, med en praktisk nedre grænse på 16 GB for enhver rigtig produktionsflåde.
- **Hold styr på metrikkernes kardinalitet.** Den er den største enkeltstående løftestang for både ClickHouses hukommelse og disk. Håndhæv labelkonventioner med lav kardinalitet, hvor du indsamler metrikker, og hold øje med antallet af aktive serier.

## PostgreSQL – konfiguration og tilstand

PostgreSQL gemmer din konfiguration og driftstilstand, ikke telemetri, så det vokser langsomt og forbliver lille ved siden af ClickHouse. Selv store installationer ligger typisk i titalsvis af GB. Standardvolumenet på **25 Gi** er fint til små installationer; planlæg 50–100 GB til større, med plads til historikken for hændelser og advarsler.

Det indeholder også køerne til OneUptimes baggrundsjob: sondernes resultater, vagttilkald, notifikationer, arbejdsgange og de planlagte job. Hvert job er en række, der skrives, når det sættes i kø, ændres, når en worker tager det, og når det slutter, og slettes senere. PostgreSQLs skrivninger vokser derfor med, hvor mange tjek dine monitorer kører: læg det på en SSD. Hver server, der behandler køerne, holder også én forbindelse åben, hvor den hører om nye job. Så længe workerne følger med, fylder køerne kun lidt, da hver kun beholder sine seneste afsluttede job. Når de kommer bagud, eller ingen server behandler en kø, hober dens job sig op på PostgreSQLs disk, indtil de kører: se [Når ingen server behandler køerne](/docs/self-hosted/architecture#når-ingen-server-behandler-køerne).

Løste hændelser og advarsler bliver, indtil hvert projekt vælger, hvor længe de skal beholdes. For at holde alle projekter til en grænse skal du indstille **Behold i højst** under **Admin Dashboard → Indstillinger → Server → Dataopbevaring**: Se [En grænse for hele serveren](/docs/incidents/settings#en-grænse-for-hele-serveren).

Med mange replikaer af app, workers og sonder kan databaseforbindelserne slippe op før lageret. Hver pod åbner som standard op til 50 forbindelser, og det medfølgende PostgreSQL tillader 500. Netop derfor indeholder chartet en valgfri connection pooler, **PgBouncer** (`pgbouncer.enabled`): Slå den til for installationer med mange replikaer.

## Valkey – cache, tællere og låse

Cachelaget kører [Valkey](https://valkey.io), det BSD-licenserede fork af Redis 7.2, som cache og til tællere som dem for hastighedsgrænserne, låse og liveopdateringer. Enhver server med Redis-protokollen kan træde i stedet, og dimensioneringen nedenfor gælder begge veje. Det er **hukommelsesbundet**, og persistens er **slået fra som standard**: Det er ikke en autoritativ datakilde og kan genopbygges. Baggrundsjob venter i PostgreSQL, så et efterslæb af dem fylder det ikke op; 2–8 GB hukommelse dækker de fleste installationer. Chartet giver det en hukommelsesgrænse på 4 Gi og begrænser dets data til 75 % af den, 3 GiB (`valkey.maxmemory`), hvor det afviser skrivninger. Dets eviction-politik er `noeviction`, så hold øje med hukommelsen: når den er fuld, kan ingen logge ind.

## Applikationens regnekraft

Ud over datalagrene dimensionerer du de tilstandsløse workloads. Indtil du sætter deres `resources`, kører hver med **små requests og en hukommelsesgrænse**: 4 Gi til appen, hver sonde og dens `browser-runner`, 3 Gi til workerne og telemetry writeren og 2 Gi til ingress-gatewayen, uden CPU-grænse. Det, du sætter i en workloads `resources`, erstatter alt dette, så sæt dens requests og dens grænse sammen. Hver kører med én replika, undtagen telemetry writeren, der kører med to.

| Workload | Values-nøgle | Vokser med |
| --- | --- | --- |
| App: dashboard, API og indtagelse | `app` | Brugere, API-kald og indkommende telemetri |
| Workers, når de er skilt fra appen | `worker` | Telemetri og behandling af baggrundsjob |
| Sonder | `probes` | Antallet af aktive monitorer |
| Ingress-gateway | `nginx` | Mængden af forespørgsler |
| Telemetry writer, når den er slået til | `telemetryWriter` | Ikke med belastningen: Den samler hver telemetri-indsættelse i ClickHouse, så den dimensioneres efter, hvad ClickHouse kan klare |

Hukommelsesgrænsen for dens container (`resources.limits.memory`) er det meste, hver af dem må bruge: Kubernetes afslutter og genstarter den, der har brug for mere. Hæv grænsen for at give den mere hukommelse. Ingen af dem kører Node.js længere, så der er ingen heap at afpasse, og `NODE_OPTIONS` ændrer intet.

Chartet indeholder **KEDA**, så appen, workers, sonder og den globale Runner kan skalere efter deres køefterslæb. Slå `keda.enabled` til sammen med hver tjenestes egen `keda.enabled` (for eksempel `app.keda.enabled`). Med en `scale`-profil er `keda.enabled` alene nok for de workers, de kritiske workers, den telemetry writer og det indtagelseslag, som profilen kører: deres egen `keda.enabled` er ikke sat fra start, og `false` holder en af dem uden for KEDA. På et cluster, der endnu ikke har KEDA, bringer den samme installation det med: Se chartets [KEDA-vejledning](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md). Tjenester, som KEDA ikke styrer, kan i stedet bruge en autoscaler baseret på CPU eller hukommelse (`autoscaling`).

Du behøver ikke at sætte sticky sessions op for appens replikaer. En side åbner sine liveopdateringer som én WebSocket: en enkelt forespørgsel, hvorefter forbindelsen bliver hos den app-pod, der svarede. På et netværk, der blokerer WebSockets, falder browseren tilbage til HTTP long-polling, hvis forespørgsler alle skal nå den samme app-pod, og ingress-gatewayen holder dem på én: dens svar på den første sætter cookien `oneuptime_realtime_route`, som angiver den app-pod, der svarede, og sidens senere forespørgsler går til den pod, så længe den kører. Det sker gennem dens forbindelsespuljer til appen: med `nginx.upstreamKeepalive.enabled: false` sender den hver forespørgsel til en vilkårlig app-pod, og long-polling virker kun med én app-replika. Hvis din egen ingress controller sender forespørgslerne til appen i gatewayens sted (`nginx.enabled: false`), så giv `/realtime` cookie-affinitet dér.

## Kør mange monitorer

Hver worker i hver sonde beder app-pods om de monitorer, der skal tjekkes, en portion ad gangen, og hver monitor, der skal tjekkes, går til præcis én af dem. Alle monitorer, der tjekkes hvert minut, skal tjekkes på samme tid i starten af hvert minut, så det, der tæller, er, hvor hurtigt et helt minuts monitorer bliver delt ud. De, der tjekkes sjældnere, har hver sit eget minut i deres interval, så et minut kun bringer en del af dem: se [Hvornår sonder kontrollerer](/docs/monitor/criteria-and-statuses#hvornår-sonder-kontrollerer). Tallene nedenfor er målt før det, med 39.700 monitorer (28.200 tjekket hvert minut og 11.500 hvert femte minut, alle i det samme) på én sonde med 20 replikaer, hvor hver databaseforespørgsel var 50 eller 100 ms langsommere end på en maskine uden belastning, som på en travl database.

### Del monitorer ud i større portioner

Hæv hver sondes hentegrænse (`monitorFetchLimit` i Helm-chartet, ellers `PROBE_MONITOR_FETCH_LIMIT`) fra 10 til 50. Hver forespørgsel deler så fem gange så mange monitorer ud til omtrent samme pris. Med tre app-pods og forespørgsler, der var 50 ms langsommere, blev hvert minuts 28.200 monitorer delt ud inden for 19 sekunder mod 44 med en grænse på 10, og de 39.700, der skal tjekkes hvert femte minut, inden for 19 sekunder mod 57. En replika af sonden kører så op til workers × hentegrænse tjek ad gangen, 150 med 3 workers: giv den hukommelsen til det, eller tilføj replikaer.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### Lad planlægningsgrænsen stå på standardværdien

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) er, hvor mange sondeforespørgsler hver app-pod kører ad gangen: en femtedel af dens databasepulje, 10 af 50. Hver pod har sin egen, så de app-pods, du tilføjer, har deres med. Med alle 39.700 klar til tjek på én gang og forespørgsler, der var 100 ms langsommere, fik én sonde 313 monitorer i sekundet fra én app-pod, 659 fra tre og 763 fra seks, og at hæve grænsen til 20 gav 7 % mere. En sonde alene må bruge hver plads i en pod, og sonder, der konkurrerer, deler dem retfærdigt. Test Monitor-kørsler har 2 pladser for sig selv, så en test når en sonde inden for dens tick på ti sekunder, uanset hvor travlt monitorerne har det. Hæv kun grænsen, hvis sondeforespørgsler bliver ved med at vente på en plads, mens databasen har kapacitet til overs, og hæv podens databasepulje sammen med den.

### Én sonde eller mange

Sæt hver monitor på de sonder, den skal tjekke fra. Hver monitor, der skal tjekkes, går til én replika af dens sonde, uanset hvor mange replikaer der spørger på samme tid, så én sonde med mange replikaer følger lige så godt med som mange sonder. Når monitorer er forsinkede, og ingen forespørgsel venter på en plads, mangler der sonder: tilføj replikaer, eller lad KEDA skalere hver sonde efter de monitorer, den skal tjekke.

### Skalér automatisk efter det, sonder venter på

`/metrics/probe-scheduling` på appens port lægger hver app-pods billede af det seneste minut sammen. Skalér app-pods med KEDA efter dens `queueDepth`, ved siden af CPU og hukommelse, og giv en advarsel, når monitorer bliver delt ud for sent:

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| Felt | Hvad det fortæller |
| --- | --- |
| `queueDepth` | Sondeforespørgsler, der venter på en plads lige nu, på alle app-pods. Over 0 i flere minutter: tilføj app-pods. |
| `slotWaitP95Ms` | Hvor længe forespørgsler ventede på en plads, på den travleste app-pod. |
| `refusalsPerMinute` | Sondeforespørgsler, der fik svaret, at serveren var optaget. |
| `reconnectsAskedPerMinute` | Svar, der bad en sondes forbindelse om at forbinde igen, så dens næste forespørgsel kan gå til en anden app-pod: nogle få i sekundet, mens en app-pod er bagud. Over 0 i flere minutter: tilføj app-pods. |
| `dispatchLagP95Seconds` | Hvor sent monitorer blev delt ud efter det tidspunkt, hvor deres interval gjorde dem klar til tjek. Tæt på dit korteste interval, mens ingen forespørgsel venter: tilføj sondereplikaer. |
| `monitorsLateByAnIntervalPerMinute` | Monitorer, der blev delt ud et helt interval for sent: tjek, der blev sprunget over. |
| `monitorTestWaitP95Seconds` | Hvor længe Test Monitor-kørsler ventede på en sonde. |

## Startniveauer

Find den telemetri, du sender om dagen, og hvor længe du beholder den, og sæt derefter rækkens `scale`-profil og volumener i dine Helm-values. En volumen markeret "profilens" er den, profilen giver en ny installation; sæt selv de andre som `clickhouse.persistence.size` og `postgresql.primary.persistence.size`. Helm-chartets [side om dimensionering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md) har den samme tabel med alt, hvad hver profil kører.

| Telemetri om dagen, før komprimering | Beholdes i | `scale` | ClickHouse-volumen | PostgreSQL-volumen | Pods beder om mindst | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Op til 7 GB | 15 dage | `small` | 50Gi, profilens | 25Gi, profilens | 2,0 CPU'er, 4,1 GiB | `docker-compose.yml` |
| Op til 7 GB | 30 dage | `small` | 100Gi | 25Gi, profilens | 2,0 CPU'er, 4,1 GiB | `docker-compose.yml` |
| Op til 30 GB | 15 dage | `medium` | 200Gi, profilens | 100Gi, profilens | 9,9 CPU'er, 19,8 GiB | `docker-compose.yml` og `docker-compose.scale.yml` |
| Op til 30 GB | 30 dage | `medium` | 400Gi | 100Gi, profilens | 9,9 CPU'er, 19,8 GiB | `docker-compose.yml` og `docker-compose.scale.yml` |
| Op til 30 GB | 90 dage | `medium` | 1200Gi | 100Gi, profilens | 9,9 CPU'er, 19,8 GiB | `docker-compose.yml` og `docker-compose.scale.yml` |
| Op til 100 GB | 30 dage | `large` | 1Ti på hver af 2 shards, profilens | 500Gi, profilens | 44,3 CPU'er, 131,3 GiB | Ingen |
| Op til 100 GB | 90 dage | `large` | 2Ti på hver af 2 shards | 500Gi, profilens | 44,3 CPU'er, 131,3 GiB | Ingen |
| Op til 400 GB | 90 dage | `petabyte` | 4Ti på hver af 4 shards, profilens | 2Ti, profilens | 119,0 CPU'er, 348,0 GiB | Ingen |

ClickHouses volumener kommer fra [lagerformlen](#lagerformel), ikke fra en målt installation: hold øje med din egen disk, og justér, som [Mål, før du binder dig](#mål-før-du-binder-dig) siger. Rækkerne `large` og `petabyte` kræver `highAvailability: true` på en ny installation: det kører ClickHouse på Altinity-operatoren med profilens shards og to replikaer af hver. Deres volumener er hver replikas, sat som `clickhouseOperator.altinity.persistence.size`, og PostgreSQLs som `postgresOperator.cnpg.persistence.size`.

Forespørgslerne er det, OneUptimes pods og de indbyggede databaser beder om ved deres færreste pods, før autoskalering tilføjer flere. Med `highAvailability` kører operatorerne databaserne i flere pods, der hver beder om sit eget: tre PostgreSQL-instanser, to replikaer af hver ClickHouse-shard og tre ClickHouse Keeper-noder. Docker Compose kører alt på én server, så det går op til `medium` med de filer, rækken nævner (se [Docker Compose](/docs/installation/docker-compose)).

En profil dimensionerer kun nye volumener. For en installation, der har sine volumener, sætter du den større størrelse og kører `helm upgrade`: chartet gør hver volumen større på stedet, hvor dens storage class tillader det.

Hver pod, der tager imod telemetri, skriver den også til en log på sin nodes egen disk, indtil ClickHouse har gemt den. Har noderne små eller langsomme diske, så giv den log et volumen: sæt chartets `telemetryWal.volume` til `claim` med en hurtigere `telemetryWal.storageClass`, eller til `memory`. Chartets [konfigurationsside](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log) sammenligner dem.

Disse niveauer dimensionerer OneUptimes backend. Den agent, du installerer på hvert overvåget cluster, er beskrevet på siden [Kubernetes-agent](/docs/telemetry/kubernetes-agent), som også viser, hvordan du skærer ned på den datamængde, den sender.

## Høj tilgængelighed

Chartets indbyggede datalagre kører som standard som **enkeltinstanser**, under hver `scale`-profil. På en ny installation gør `highAvailability: true` PostgreSQL og ClickHouse højt tilgængelige med én indstilling:

| Datalager | Til høj tilgængelighed |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` kører det på den medfølgende [CloudNativePG](https://cloudnative-pg.io)-operator (`postgresOperator.cnpg.enabled`) med **3 instanser** (`postgresOperator.cnpg.instances`): en primær og to hot standbys med automatisk failover. |
| **ClickHouse** | `highAvailability: true` kører det på den medfølgende [Altinity](https://github.com/Altinity/clickhouse-operator)-operator (`clickhouseOperator.altinity.enabled`) med **2 eller flere replikaer pr. shard** (`clickhouseOperator.altinity.cluster.replicasCount`). Dens medfølgende ClickHouse Keeper kører på **3 noder** for quorum. Tilføj shards (`shardsCount`), når én nodes disk eller hukommelse bliver grænsen. |
| **Valkey** | Chartet replikerer ikke Valkey: cachen forbliver en **enkelt pod**. For en cache med failover skal du pege OneUptime mod en Redis eller Valkey, du selv har, med Sentinel (`externalValkey.sentinel`) eller mod en administreret tjenestes primære endpoint (`externalValkey`), ikke et i cluster-tilstand. |

> [!WARNING]
> `highAvailability: true` flytter ingen data. På en eksisterende installation bliver enkeltinstansdatabaserne, hvor de er, og installationsnoterne udskriver den opgradering, der flytter hver af dem over på sin operator, som chartets vejledninger beskriver – for [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) og for [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md). Slår du selv en af operatorerne til, ville det starte en ny, tom database, så chartet afviser det, indtil dataene er flyttet.

## Opbevaring, og hvordan den påvirker lageret

Opbevaring af telemetri er en **ClickHouse-TTL talt i dage**. Hver udgave har projektets standard under **Projektindstillinger > Telemetri og APM > Dataopbevaring** (**Standardopbevaring (dage)**); når intet er sat, er den 15 dage. [Enterprise Edition](/docs/self-hosted/enterprise) tilføjer tilsidesættelser: pr. signal (logs, traces, metrikker, profiler), pr. log-alvorlighed og trace-status og pr. tjeneste eller ressource.

Logs, metrikker, traces, undtagelser og profiler slettes én dag ad gangen, ved den første midnat (ClickHouse-servertid) efter deres opbevaring udløber, så ClickHouse slipper for at omskrive hver dag af dem hvert par timer, mens den udløber. Hver opbevaring udløber for sig: Traces med fejl, der opbevares i 90 dage, holder ikke resten af deres dags traces på disken. Lige før midnat ligger der stadig op til én dag mere end opbevaringsvinduet på disken: Dimensionér logs, metrikker, traces, undtagelser og profiler til **opbevaringsdage + 1**.

Fordi opbevaringen ganger ClickHouses lager, skal du beslutte den, før du dimensionerer disken. For at holde ældre telemetri på billigere lager kan Helm-chartet flytte den til en S3-, GCS- eller Azure-bucket, du selv har, efterhånden som ClickHouse fylder sin volumen: se [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Til flerårig opbevaring af compliance-hensyn forlænger du opbevaringsvinduet og dimensionerer ClickHouses lager, eller dets bucket, derefter, eller du eksporterer til et eksternt arkiv efter eget valg.

## Mål, før du binder dig

Telemetrimængden svinger enormt med applikationslogs' detaljeringsgrad, antallet af namespaces, scrape-intervallet og om DEBUG-logning er slået til et sted. Brug niveauerne ovenfor som udgangspunkter: **indsaml fra dit miljø i mindst fire uger**, mål de faktiske GB om dagen for hvert signal, og dimensionér så opbevaring og lager ud fra rigtige data.

Når OneUptime kører, måler **Admin Dashboard → OneUptime-tilstand → Kapacitet** dette for dig under **Kapacitetsplan**. Den lægger den telemetri sammen, som hver af de seneste 30 dage tog imod, regner ud, hvad ClickHouses disk stabiliserer sig på, og læser kapacitetstjekkene. Niveauerne ovenfor siger, hvor du skal starte, ikke det meste en profil kan tage imod. Planen går kun efter dem, hvor der ikke er valgt en profil; den nævner en større, når noget på serveren er knapt: en grænse er næsten nået, eller telemetri bliver afvist, fordi den kommer hurtigere ind, end ClickHouse gemmer den. Den siger, hvad den målte og over hvilke dage, og skriver ændringen: på Kubernetes en `helm upgrade`, der sætter `scale` og, når ClickHouses volume ikke har plads til halvanden gang så meget, som dens data stabiliserer sig på, volumets størrelse; på Docker Compose de linjer i `config.env`, der skal tilføjes før `npm start`.

## Næste trin

:::cards
- [Docker Compose](/docs/installation/docker-compose): Krav til en installation på en enkelt server.
- [Selvhostet arkitektur](/docs/self-hosted/architecture): Hvordan komponenterne hænger sammen.
- [Kubernetes-agent](/docs/telemetry/kubernetes-agent): Collectoren, der sender et clusters telemetri.
- [Enterprise Edition](/docs/self-hosted/enterprise): Tilsidesættelser af opbevaring og de andre Enterprise-funktioner.
:::
