# Dimensjonering og kapasitetsplanlegging

Planlegg CPU, minne og disk for en selvdriftet OneUptime på Kubernetes med [Helm-chartet](https://artifacthub.io/packages/helm/oneuptime/oneuptime). Dimensjoner de tre datalagrene – **ClickHouse**, **PostgreSQL** og **Valkey** – og applikasjonen hver for seg, start fra et av nivåene nedenfor, og juster når du har ekte tall.

> [!IMPORTANT]
> Chartets standardverdier er ikke en produksjonsdimensjonering. Uten en `scale`-profil ber tjenestene det kjører, om **lite CPU og minne**, omtrent 2 CPU-er og 4 GiB til sammen, og PostgreSQL og ClickHouse får ingen minnegrense og små volumer på **25 Gi**, slik at chartet kan installeres på alle clustere. For alt utover en prøve setter du `scale`-profilen og volumene som [startnivåene](#startnivåer) gir for telemetrien din.

Bruker du heller Docker Compose-installasjonen på én server? Den er enklere å dimensjonere: Se [kravene](/docs/installation/docker-compose#krav) (16 GB minne, 8 kjerner og 400 GB disk anbefales).

:::cards
- [Hva som får hvert datalager til å vokse](#hva-som-får-hvert-datalager-til-å-vokse): Tre lagre som vokser med tre ulike ting.
- [Startnivåer](#startnivåer): `scale`-profilen og volumene for telemetrien din.
- [Høy tilgjengelighet](#høy-tilgjengelighet): Replikaer og failover for hvert datalager.
- [Oppbevaring](#oppbevaring-og-hvordan-den-påvirker-lagringen): Innstillingen som ganger disken din.
:::

## Dimensjoner installasjonen din

:::steps
1. Finn ut hvor mye telemetri du sender: antall GB logger, målinger og traces per dag. Mål det på en liten installasjon hvis du kan.
2. Bestem hvor mange dager du vil beholde det. Oppbevaringen ganger ClickHouse-disken (se [Oppbevaring](#oppbevaring-og-hvordan-den-påvirker-lagringen)).
3. Regn ut ClickHouse-disken med [lagringsformelen](#lagringsformel), og deretter PostgreSQL og Valkey ut fra deres egne avsnitt.
4. Finn telemetrien og oppbevaringen din i [startnivåene](#startnivåer), og sett `scale`-profilen og volumene den gir, i Helm-values.
5. Slå på [høy tilgjengelighet](#høy-tilgjengelighet) for datalagrene som trenger det, og følg deretter den faktiske bruken og juster.
:::

## Hva som får hvert datalager til å vokse

OneUptime trenger tre datalagre i produksjon. Hvert vokser med noe forskjellig, så dimensjoner dem uavhengig av hverandre.

```mermaid title="Hva hvert datalager vokser med"
flowchart TB
    Tel["Logger,<br/>målinger,<br/>traces"] -->|"inntakshastighet<br/>× oppbevaring"| CH[("ClickHouse")]
    State["Monitorer,<br/>hendelser,<br/>brukere,<br/>jobbkøer"] -->|"antall<br/>objekter,<br/>historikk<br/>og jobber"| PG[("PostgreSQL")]
    Work["Cache, tellere,<br/>låser"] -->|"aktivitet"| VK[("Valkey")]
```

| Datalager | Hva det lagrer | Hva som bestemmer størrelsen |
| --- | --- | --- |
| **ClickHouse** | All telemetri – logger, målinger, traces, exceptions, profiler | Telemetri: **inntakshastighet × oppbevaring**. Dette er ~95 % av lagringen din og den største kostnaden. |
| **PostgreSQL** | Konfigurasjon og tilstand – monitorer, hendelser, varsler, brukere, team, prosjekter, arbeidsflyter, statussider, dashbord. Køene til bakgrunnsjobbene | **Antall objekter og historikk**, ikke telemetrimengden. Vokser sakte. Skrivingene vokser med jobbene. |
| **Valkey** | Cache, tellere, låser og direkteoppdateringer | **Aktivitet**: samtidige forespørsler, innlogginger og åpne sider. Minnebundet og beskjedent. Ikke en autoritativ datakilde. |

OneUptime trenger aldri objektlagring (S3, MinIO) for å kjøre. Med Helm-chartet kan ClickHouse beholde eldre telemetri i en S3-, GCS- eller Azure-bøtte du eier, som sitt kalde lag: se [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Sikkerhetskopier til objektlagring trenger også en bøtte: Barman Cloud-pluginen for CloudNativePG, eller [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) for ClickHouse. Chartets egen CloudNativePG-sikkerhetskopi (`postgresOperator.cnpg.backup`) tar volum-snapshots og trenger ingen objektlagring. CloudNativePG sletter aldri gamle snapshots: Rydd dem selv, ellers fortsetter de å vokse.

## ClickHouse – den største faktoren

Nesten all lagringen din og en stor del av minnet går til ClickHouse, fordi hver logglinje, hvert målingspunkt, hvert trace-span og hver exception ligger der.

### Lagringsformel

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

Den ekstra dagen er det som ligger på disken før slettingen ved hver midnatt (se [Oppbevaring](#oppbevaring-og-hvordan-den-påvirker-lagringen)). Komprimeringen avhenger av signalet; [startnivåene](#startnivåer) regner med 3, en blanding av logger og målinger:

| Signal | Typisk komprimering | Hva som endrer den |
| --- | --- | --- |
| Logger | Omtrent 5:1 | Logger komprimeres godt. |
| Målinger | Omtrent 2:1 | Høy **kardinalitet** på etiketter blåser opp disk og minne raskere enn det rå volumet gjør. Hold kardinaliteten på etikettene lav. |
| Traces | Midt imellom | Span-attributtene du sender. |

### Regneeksempel

En flåte på **10 clustere**, hvert med rundt 10 noder og 100 poder som logger på INFO-nivå, produserer grovt regnet **50–150 GB rå logger per cluster over 30 dager** (omtrent 1,7–5 GB per dag per cluster). For hele flåten, med målinger og traces lagt til og etter komprimering, budsjetterer du grovt regnet **5–15 GB komprimert telemetri per dag**.

| Oppbevaring | Én replika | 2 replikaer + 30 % reserve |
| --- | --- | --- |
| 30 dager | ~150–450 GB | **~0,4–1,2 TB** |
| 90 dager | ~0,45–1,35 TB | **~1,2–3,5 TB** |

Lagringen vokser **lineært med oppbevaringen**: Et vindu på 90 dager koster omtrent tre ganger så mye som et på 30.

Når serveren kjører, viser **Admin Dashboard → OneUptime-tilstand → Kapasitet** hvor full disken til ClickHouse er, de siste 30 dagene og når den blir full, og hovedadministratorene får en e-post ved 80 %, eller så snart den ventes å bli full innen 14 dager, og igjen ved 90 %. Se [ClickHouse-disk](/docs/self-hosted/clickhouse-disk).

### Minne og disktype

- **Bruk NVMe eller SSD.** Telemetri er skrivetung med utbrudd av aggregeringslesinger; ClickHouse sliter på roterende disker.
- **Gi ClickHouse rikelig med minne.** Aggregeringsspørringer krever mye minne. Som tommelfingerregel dimensjonerer du minnet til 25–50 % av dine *varme* (nylig spurte) komprimerte data, med et praktisk minimum på 16 GB for enhver ekte produksjonsflåte.
- **Hold kardinaliteten til målinger i sjakk.** Den er den største enkeltstående spaken på både minne og disk i ClickHouse. Innfør etikettkonvensjoner med lav kardinalitet der du samler inn målinger, og følg med på antallet aktive serier.

## PostgreSQL – konfigurasjon og tilstand

PostgreSQL lagrer konfigurasjonen og driftstilstanden din, ikke telemetri, så det vokser sakte og forblir lite ved siden av ClickHouse. Selv store installasjoner ligger vanligvis på noen titalls GB. Standardvolumet på **25 Gi** holder for små installasjoner; planlegg 50–100 GB for større, med plass til historikken for hendelser og varsler.

Det inneholder også køene til OneUptimes bakgrunnsjobber: resultatene fra sondene, vakttilkallinger, varslinger, arbeidsflyter og de planlagte jobbene. Hver jobb er en rad som skrives når den legges i kø, endres når en worker tar den og når den er ferdig, og slettes senere. Skrivingene til PostgreSQL vokser derfor med hvor mange sjekker monitorene dine kjører: Legg det på en SSD. Hver server som tar jobbene i køene, holder også én tilkobling åpen, der den får vite om nye jobber. Så lenge workerne holder følge, tar køene liten plass, siden hver bare beholder de siste ferdige jobbene sine. Når de kommer på etterskudd, eller ingen server tar en kø, hoper jobbene i den seg opp på disken til PostgreSQL til de kjører: se [Når ingen server tar køene](/docs/self-hosted/architecture#når-ingen-server-tar-køene).

Løste hendelser og varsler blir værende til hvert prosjekt velger hvor lenge de skal beholdes. For å holde alle prosjekter til en grense setter du **Behold i høyst** under **Admin Dashboard → Innstillinger → Server → Dataoppbevaring**: Se [En grense for hele serveren](/docs/incidents/settings#en-grense-for-hele-serveren).

Med mange replikaer av app, workere og sonder kan databasetilkoblingene ta slutt før lagringen. Hver pod åpner som standard opptil 50 tilkoblinger, og den medfølgende PostgreSQL-en tillater 500. Nettopp for dette inneholder chartet en valgfri connection pooler, **PgBouncer** (`pgbouncer.enabled`): Slå den på for installasjoner med mange replikaer.

## Valkey – cache, tellere og låser

Cachelaget kjører [Valkey](https://valkey.io), den BSD-lisensierte forken av Redis 7.2, som cache og til tellere som dem for hastighetsgrensene, låser og direkteoppdateringer. Enhver server med Redis-protokollen kan erstatte det, og dimensjoneringen nedenfor gjelder uansett. Det er **minnebundet**, og persistens er **av som standard**: Det er ikke en autoritativ datakilde og kan bygges opp på nytt. Bakgrunnsjobber venter i PostgreSQL, så et etterslep av dem fyller det ikke opp; 2–8 GB minne dekker de fleste installasjoner. Chartet gir det en minnegrense på 4 Gi og begrenser dataene til 75 % av den, 3 GiB (`valkey.maxmemory`), der det avviser skrivinger. Eviction-policyen er `noeviction`, så følg med på minnet: Når det er fullt, kan ingen logge inn.

## Applikasjonens regnekraft

I tillegg til datalagrene dimensjonerer du de tilstandsløse arbeidslastene. Til du setter deres `resources`, kjører hver med **små requests og en minnegrense**: 4 Gi for appen, hver sonde og dens `browser-runner`, 3 Gi for workerne og telemetry writeren, og 2 Gi for ingress-gatewayen, uten CPU-grense. Det du setter i en arbeidslasts `resources`, erstatter alt dette, så sett requests og grense sammen. Hver kjører med én replika, unntatt telemetry writeren, som kjører med to.

| Arbeidslast | Values-nøkkel | Vokser med |
| --- | --- | --- |
| App: dashbord, API og inntak | `app` | Brukere, API-kall og innkommende telemetri |
| Workere, når de er skilt fra appen | `worker` | Telemetri og behandling av bakgrunnsjobber |
| Sonder | `probes` | Antallet aktive monitorer |
| Ingress-gateway | `nginx` | Mengden forespørsler |
| Telemetry writer, når den er slått på | `telemetryWriter` | Ikke med lasten: Den samler hvert telemetri-innsett i ClickHouse, så den dimensjoneres etter hva ClickHouse tåler |

Minnegrensen til containeren (`resources.limits.memory`) er det meste hver av dem kan bruke: Kubernetes avslutter den som trenger mer, og starter den på nytt. Øk grensen for å gi den mer minne. Ingen av dem kjører Node.js lenger, så det er ingen heap å tilpasse, og `NODE_OPTIONS` endrer ingenting.

Chartet inneholder **KEDA**, slik at appen, workerne, sondene og den globale Runneren kan skalere etter køetterslepet sitt. Slå på `keda.enabled` sammen med hver tjenestes egen `keda.enabled` (for eksempel `app.keda.enabled`). Med en `scale`-profil er `keda.enabled` alene nok for workerne, de kritiske workerne, telemetry writeren og inntakslaget som profilen kjører, siden deres egen `keda.enabled` ikke er satt fra start, og `false` holder en av dem utenfor KEDA. På et cluster som ennå ikke har KEDA, tar den samme installasjonen det med: Se chartets [KEDA-veiledning](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md). Tjenester som KEDA ikke styrer, kan i stedet bruke en autoskalerer basert på CPU eller minne (`autoscaling`).

Du trenger ikke å sette opp sticky sessions for appens replikaer. En side åpner liveoppdateringene sine som én WebSocket: én forespørsel, hvoretter tilkoblingen blir værende hos app-poden som svarte. På et nettverk som blokkerer WebSockets, faller nettleseren tilbake til HTTP long-polling, der alle forespørslene må nå den samme app-poden, og ingress-gatewayen holder dem på én: svaret dens på den første setter cookien `oneuptime_realtime_route`, som angir app-poden som svarte, og sidens senere forespørsler går til den poden så lenge den kjører. Det skjer gjennom tilkoblingspoolene dens til appen: med `nginx.upstreamKeepalive.enabled: false` sender den hver forespørsel til en hvilken som helst app-pod, og long-polling virker bare med én app-replika. Hvis din egen ingress controller sender forespørslene til appen i stedet for gatewayen (`nginx.enabled: false`), gi `/realtime` cookie-affinitet der.

## Kjør mange monitorer

Hver worker i hver sonde ber app-podene om monitorene som skal sjekkes, en porsjon om gangen, og hver monitor som skal sjekkes, går til nøyaktig én av dem. Alle monitorer som sjekkes hvert minutt, skal sjekkes samtidig ved starten av hvert minutt, så det som teller, er hvor raskt et helt minutts monitorer blir delt ut. De som sjekkes sjeldnere, har hver sitt eget minutt i intervallet sitt, så et minutt bare bringer en del av dem: se [Når sonder sjekker](/docs/monitor/criteria-and-statuses#når-sonder-sjekker). Tallene nedenfor er målt før det, med 39 700 monitorer (28 200 sjekket hvert minutt og 11 500 hvert femte minutt, alle i det samme) på én sonde med 20 replikaer, der hver databasespørring var 50 eller 100 ms tregere enn på en maskin uten belastning, som på en travel database.

### Del ut monitorer i større porsjoner

Øk hentegrensen til hver sonde (`monitorFetchLimit` i Helm-chartet, ellers `PROBE_MONITOR_FETCH_LIMIT`) fra 10 til 50. Hver forespørsel deler da ut fem ganger så mange monitorer til omtrent samme kostnad. Med tre app-poder og spørringer som var 50 ms tregere, ble hvert minutts 28 200 monitorer delt ut innen 19 sekunder mot 44 med en grense på 10, og de 39 700 som skal sjekkes hvert femte minutt, innen 19 sekunder mot 57. En replika av sonden kjører da opptil workers × hentegrense sjekker om gangen, 150 med 3 workers: gi den minnet til det, eller legg til replikaer.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### La planleggingsgrensen stå på standardverdien

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) er hvor mange sondeforespørsler hver app-pod kjører om gangen: en femtedel av databasepoolen dens, 10 av 50. Hver pod har sin egen, så app-podene du legger til, har med seg sin. Med alle 39 700 klare til sjekk samtidig og spørringer som var 100 ms tregere, fikk én sonde 313 monitorer i sekundet fra én app-pod, 659 fra tre og 763 fra seks, og å øke grensen til 20 ga 7 % mer. En sonde alene kan bruke hver plass i en pod, og sonder som konkurrerer, deler dem rettferdig. Test Monitor-kjøringer har 2 egne plasser, så en test når en sonde innen dens tikk på ti sekunder, uansett hvor travelt monitorene har det. Øk grensen bare hvis sondeforespørsler stadig venter på en plass mens databasen har kapasitet til overs, og øk databasepoolen til poden sammen med den.

### Én sonde eller mange

Sett hver monitor på sondene den må sjekke fra. Hver monitor som skal sjekkes, går til én replika av sonden sin, uansett hvor mange replikaer som spør samtidig, så én sonde med mange replikaer holder følge like godt som mange sonder. Når monitorer er forsinket og ingen forespørsel venter på en plass, er det for få sonder: legg til replikaer, eller la KEDA skalere hver sonde etter monitorene den har som skal sjekkes.

### Skaler automatisk etter det sondene venter på

`/metrics/probe-scheduling` på porten til appen legger sammen hver app-pods bilde av det siste minuttet. Skaler app-podene med KEDA etter `queueDepth` derfra, ved siden av CPU og minne, og varsle når monitorer blir delt ut for sent:

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| Felt | Hva det forteller |
| --- | --- |
| `queueDepth` | Sondeforespørsler som venter på en plass nå, på alle app-podene. Over 0 i flere minutter: legg til app-poder. |
| `slotWaitP95Ms` | Hvor lenge forespørsler ventet på en plass, på den travleste app-poden. |
| `refusalsPerMinute` | Sondeforespørsler som fikk svar om at serveren var opptatt. |
| `reconnectsAskedPerMinute` | Svar som ba en sondes tilkobling om å koble til på nytt, så den neste forespørselen kan gå til en annen app-pod: noen få i sekundet mens en app-pod henger etter. Over 0 i flere minutter: legg til app-poder. |
| `dispatchLagP95Seconds` | Hvor sent monitorer ble delt ut etter tidspunktet da intervallet deres gjorde dem klare til sjekk. Nær ditt korteste intervall mens ingen forespørsel venter: legg til sondereplikaer. |
| `monitorsLateByAnIntervalPerMinute` | Monitorer som ble delt ut et helt intervall for sent: sjekker som ble hoppet over. |
| `monitorTestWaitP95Seconds` | Hvor lenge Test Monitor-kjøringer ventet på en sonde. |

## Startnivåer

Finn hvor mye telemetri du sender om dagen og hvor lenge du beholder den, og sett deretter radens `scale`-profil og volumer i Helm-values. Et volum merket «profilens» er det profilen gir en ny installasjon; de andre setter du selv, som `clickhouse.persistence.size` og `postgresql.primary.persistence.size`. Helm-chartets [dimensjoneringsside](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md) har den samme tabellen, med alt hver profil kjører.

| Telemetri om dagen, før komprimering | Beholdes i | `scale` | ClickHouse-volum | PostgreSQL-volum | Podene ber om minst | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Opptil 7 GB | 15 dager | `small` | 50Gi, profilens | 25Gi, profilens | 2,0 CPU-er, 4,1 GiB | `docker-compose.yml` |
| Opptil 7 GB | 30 dager | `small` | 100Gi | 25Gi, profilens | 2,0 CPU-er, 4,1 GiB | `docker-compose.yml` |
| Opptil 30 GB | 15 dager | `medium` | 200Gi, profilens | 100Gi, profilens | 9,9 CPU-er, 19,8 GiB | `docker-compose.yml` og `docker-compose.scale.yml` |
| Opptil 30 GB | 30 dager | `medium` | 400Gi | 100Gi, profilens | 9,9 CPU-er, 19,8 GiB | `docker-compose.yml` og `docker-compose.scale.yml` |
| Opptil 30 GB | 90 dager | `medium` | 1200Gi | 100Gi, profilens | 9,9 CPU-er, 19,8 GiB | `docker-compose.yml` og `docker-compose.scale.yml` |
| Opptil 100 GB | 30 dager | `large` | 1Ti på hver av 2 shards, profilens | 500Gi, profilens | 44,3 CPU-er, 131,3 GiB | Ingen |
| Opptil 100 GB | 90 dager | `large` | 2Ti på hver av 2 shards | 500Gi, profilens | 44,3 CPU-er, 131,3 GiB | Ingen |
| Opptil 400 GB | 90 dager | `petabyte` | 4Ti på hver av 4 shards, profilens | 2Ti, profilens | 119,0 CPU-er, 348,0 GiB | Ingen |

Volumene til ClickHouse kommer fra [lagringsformelen](#lagringsformel), ikke fra en målt installasjon: Følg med på din egen disk og juster, slik [Mål før du bestemmer deg](#mål-før-du-bestemmer-deg) sier. Radene `large` og `petabyte` krever `highAvailability: true` på en ny installasjon: Det kjører ClickHouse på Altinity-operatoren, med profilens shards og to replikaer av hver. Volumene deres gjelder hver replika, satt som `clickhouseOperator.altinity.persistence.size`, og volumet til PostgreSQL som `postgresOperator.cnpg.persistence.size`.

Forespørslene er det OneUptimes pods og de innebygde databasene ber om med færrest mulig pods, før autoskalering legger til noen. Med `highAvailability` kjører operatorene databasene i flere pods, som hver ber om sitt: tre PostgreSQL-instanser, to replikaer av hver ClickHouse-shard og tre ClickHouse Keeper-noder. Docker Compose kjører alt på én server, så det går opp til `medium`, med filene raden nevner (se [Docker Compose](/docs/installation/docker-compose)).

En profil dimensjonerer bare nye volumer. For en installasjon som allerede har volumene sine, setter du den større størrelsen og kjører `helm upgrade`: Chartet utvider hvert volum på stedet der lagringsklassen tillater det.

Hver pod som tar imot telemetri, skriver den også til en logg på nodens egen disk til ClickHouse har lagret den. Har nodene små eller trege disker, gir du den loggen et volum: Sett chartets `telemetryWal.volume` til `claim`, med en raskere `telemetryWal.storageClass`, eller til `memory`. Chartets [konfigurasjonsside](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log) sammenligner dem.

Disse nivåene dimensjonerer OneUptime-backenden. Agenten du installerer på hvert overvåkede cluster, er beskrevet på siden [Kubernetes-agent](/docs/telemetry/kubernetes-agent), som også viser hvordan du kutter datamengden den sender.

## Høy tilgjengelighet

Chartets innebygde datalagre kjører som standard som **enkeltinstanser**, under hver `scale`-profil. På en ny installasjon gjør `highAvailability: true` PostgreSQL og ClickHouse høyt tilgjengelige med én innstilling:

| Datalager | For høy tilgjengelighet |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` kjører den på den medfølgende [CloudNativePG](https://cloudnative-pg.io)-operatoren (`postgresOperator.cnpg.enabled`) med **3 instanser** (`postgresOperator.cnpg.instances`): en primær og to hot standbys, med automatisk failover. |
| **ClickHouse** | `highAvailability: true` kjører den på den medfølgende [Altinity](https://github.com/Altinity/clickhouse-operator)-operatoren (`clickhouseOperator.altinity.enabled`) med **2 eller flere replikaer per shard** (`clickhouseOperator.altinity.cluster.replicasCount`). Den medfølgende ClickHouse Keeper kjører på **3 noder** for quorum. Legg til shards (`shardsCount`) når disken eller minnet til én node blir grensen. |
| **Valkey** | Chartet replikerer ikke Valkey: cachen forblir en **enkelt pod**. For en cache med failover peker du OneUptime mot en egen Redis eller Valkey med Sentinel (`externalValkey.sentinel`), eller mot det primære endepunktet til en administrert tjeneste (`externalValkey`), ikke et i cluster-modus. |

> [!WARNING]
> `highAvailability: true` flytter ingen data. På en eksisterende installasjon blir enkeltinstansdatabasene værende der de er, og installasjonsnotatene skriver ut oppgraderingen som flytter hver av dem over på operatoren sin, slik chartets veiledninger beskriver – for [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) og for [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md). Å slå på en av operatorene selv ville starte en ny, tom database, så chartet nekter det til dataene er flyttet.

## Oppbevaring og hvordan den påvirker lagringen

Oppbevaring av telemetri er en **ClickHouse-TTL regnet i dager**. Hver utgave har prosjektets standard under **Prosjektinnstillinger > Telemetri og APM > Dataoppbevaring** (**Standard oppbevaring (dager)**); når ingenting er satt, er den 15 dager. [Enterprise Edition](/docs/self-hosted/enterprise) legger til overstyringer: per signal (logger, traces, målinger, profiler), per alvorlighetsgrad for logger og trace-status, og per tjeneste eller ressurs.

Logger, målinger, traces, unntak og profiler slettes én dag om gangen, ved den første midnatt (servertiden til ClickHouse) etter at oppbevaringen deres er ute, slik at ClickHouse slipper å skrive om hver dag av dem med noen timers mellomrom mens den går ut. Hver oppbevaring går ut for seg: Traces med feil som oppbevares i 90 dager, holder ikke resten av tracene fra samme dag på disken. Like før midnatt ligger det fortsatt opptil én dag mer enn oppbevaringsvinduet på disken: Dimensjoner logger, målinger, traces, unntak og profiler for **oppbevaringsdager + 1**.

Fordi oppbevaringen ganger lagringen i ClickHouse, bestemmer du den før du dimensjonerer disken. For å beholde eldre telemetri på billigere lagring kan Helm-chartet flytte den til en S3-, GCS- eller Azure-bøtte du eier, etter hvert som ClickHouse fyller volumet sitt: se [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). For flerårig oppbevaring av hensyn til etterlevelse forlenger du oppbevaringsvinduet og dimensjonerer lagringen i ClickHouse, eller bøtta, deretter, eller eksporterer til et eksternt arkiv du velger selv.

## Mål før du bestemmer deg

Telemetrimengden varierer enormt med hvor detaljerte applikasjonsloggene er, antall namespaces, scrape-intervallet og om DEBUG-logging er slått på noe sted. Bruk nivåene ovenfor som utgangspunkt: **samle inn fra miljøet ditt i minst fire uker**, mål de faktiske GB per dag for hvert signal, og dimensjoner deretter oppbevaring og lagring ut fra ekte data.

Når OneUptime kjører, måler **Admin Dashboard → OneUptime-tilstand → Kapasitet** dette for deg, under **Kapasitetsplan**. Den legger sammen telemetrien hver av de siste 30 dagene tok, regner ut hva disken til ClickHouse stabiliserer seg på, og leser kapasitetssjekkene. Nivåene ovenfor sier hvor du bør starte, ikke hvor mye en profil tåler på det meste. Planen går bare etter dem der ingen profil er valgt; den nevner en større når noe på serveren er knapt: En grense er nesten nådd, eller telemetri blir avvist fordi den kommer inn raskere enn ClickHouse lagrer den. Den sier hva den målte og over hvilke dager, og skriver ut endringen: på Kubernetes en `helm upgrade` som setter `scale` og, når volumet til ClickHouse ikke har plass til halvparten så mye til som dataene stabiliserer seg på, størrelsen på volumet; på Docker Compose linjene i `config.env` som skal legges til før `npm start`.

## Neste steg

:::cards
- [Docker Compose](/docs/installation/docker-compose): Krav for en installasjon på én server.
- [Selvdriftet arkitektur](/docs/self-hosted/architecture): Hvordan komponentene henger sammen.
- [Kubernetes-agent](/docs/telemetry/kubernetes-agent): Collectoren som sender telemetrien fra et cluster.
- [Enterprise Edition](/docs/self-hosted/enterprise): Overstyringer av oppbevaring og de andre Enterprise-funksjonene.
:::
