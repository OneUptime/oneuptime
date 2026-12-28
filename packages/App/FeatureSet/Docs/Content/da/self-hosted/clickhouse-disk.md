# ClickHouse-disk

ClickHouse indeholder al en servers telemetri: dens protokoller, metrikker, spor, undtagelser og profiler. Når en af dens diske bliver fyldt, holder ClickHouse op med at gemme telemetri. OneUptime tjekker hver ClickHouse-disk hvert femte minut og giver masteradministratorerne besked, før en bliver fyldt.

:::cards
- [Hvad du får besked om](#hvad-du-får-besked-om): En e-mail og derefter en besked om nedbrud.
- [Hvornår den bliver fyldt](#hvornår-den-bliver-fyldt): Prognosen og hver disks seneste 30 dage.
- [Ændr eller slå notifikationen fra](#ændr-eller-slå-notifikationen-fra): Én kontakt på ClickHouse-siden.
- [Giv ClickHouse mere plads](#giv-clickhouse-mere-plads): En større disk eller mindre telemetri.
- [Automatisk oprydning](#automatisk-oprydning): Slet den ældste telemetri for at skabe plads.
- [Sæt dem fra din konfiguration](#sæt-dem-fra-din-konfiguration): Helm-værdier eller `config.env`, for en ny server.
- [Når ClickHouse afviser telemetri](#når-clickhouse-afviser-telemetri): Skrivebeskyttede tabeller og Keeper.
- [Telemetri over sin opbevaringstid](#telemetri-over-sin-opbevaringstid): Det, ClickHouse skulle have slettet, og hvordan du frigør pladsen.
:::

## Hvad du får besked om

Den fyldteste disk tæller: på en klynge er det den fyldteste disk på noget shard eller nogen replika. Det gør en disk, der forventes at blive fyldt inden for 14 dage, også, uanset hvor fuld den er: se [Hvornår den bliver fyldt](#hvornår-den-bliver-fyldt).

| Disk brugt | Hvad der sker |
| --- | --- |
| 80 %, tærsklen for underretning | **OneUptime-tilstand > Kapacitet** viser **ClickHouse-disk** som tæt på sin grænse, med den indstilling, der giver den mere plads. Hver masteradministrator får en e-mail. |
| Forventes at blive fyldt inden for 14 dage | Det samme som ved tærsklen. E-mailen siger, hvornår disken bliver fyldt. |
| Forventes at blive fyldt inden for 3 dage | Hver masteradministrator får den anden e-mail, markeret som kritisk. |
| 90 % | Hver masteradministrator får den anden e-mail, markeret som kritisk, og en besked om nedbrud via push og SMS, gennem de kanaler, der er valgt under **OneUptime-tilstand > Besked om nedbrud** i Admin Dashboard. |
| 5 point under tærsklen (75 %) | Sund igen. Næste gang disken bliver fyldt, får du besked igen. |
| Under 85 % efter en besked om nedbrud | En besked om nedbrud siger, at disken har plads igen. |

Hver e-mail sendes én gang. Beskeden om nedbrud, der siger, at disken har plads igen, sendes inden for 5 minutter, og enhver anden højst én gang i timen.

Dette er slået til for alle servere, nye eller opgraderede. En server, der er opgraderet fra en udgivelse, hvor det var slået fra, slår det til: se [Opgradering](/docs/installation/upgrading#andre-ændringer-i-18).

## Hvornår den bliver fyldt

OneUptime forudsiger, hvornår hver ClickHouse-disk bliver fyldt, ud fra det, ClickHouse allerede ved: hvor meget en dags telemetri fylder på disken over de seneste syv hele dage, og hvor længe en dags telemetri bliver, før dens opbevaringstid sletter den. Så en disk, der stadig fyldes op til det, dens opbevaringstid beholder, siges ikke at blive fyldt: telemetri, der beholdes i 15 dage, holder op med at få disken til at vokse, når dens første dag er slettet. Forudsigelsen dækker kun telemetri. Hvad der ellers vokser på disken, f.eks. PostgreSQL, images og backups med Docker Compose, tæller med i, hvor fuld disken er, og dermed i e-mailene ved 80 % og 90 %.

- **OneUptime-tilstand > Kapacitet** og **OneUptime-tilstand > ClickHouse** viser hver disks seneste 30 dage og siger, hvornår den bliver fyldt, f.eks. "Med 40 GB om dagen er den fuld om cirka 5 dage", eller hvor dens telemetri holder op med at vokse, f.eks. "Telemetrien holder op med at vokse, når den når sin opbevaringstid. Så er cirka 480 GB af 500 GB på disken i brug, hvis intet andet på den vokser".
- **OneUptime-tilstand > Kapacitet** siger under **Kapacitetsplan**, om disken har plads til halvanden gang det, dens data stabiliserer sig på, og hvilken størrelse der giver den plads: med den `helm upgrade`, der sætter den på Kubernetes, eller som den størrelse, serverens disk skal vokse til på Docker Compose.
- En disk, der forventes at blive fyldt inden for 14 dage, er tæt på sin grænse, uanset hvor fuld den er: hver masteradministrator får e-mailen, som siger, hvornår den bliver fyldt, og OneUptime-tilstand viser et fund **ClickHouse-disk** med dagen. Inden for 3 dage får de den anden e-mail, markeret som kritisk, og fundet er et, der skal rettes. Beskeden om nedbrud via push og SMS sendes stadig ved 90 % brugt.
- En ny server siger, at der endnu ikke er historik nok: prognosen kræver tre dages telemetri på disken.
- Hvor ClickHouses parts ikke kan læses, f.eks. på en node, der ikke svarer, læser prognosen i stedet diskens egne målinger: medianen af dens ændringer fra den ene dag til den næste over de seneste to uger.
- En tabel, der indeholder telemetri, som ClickHouse skulle have slettet, forventes at beholde det hele, da dens opbevaringstid ikke bliver anvendt: se [Telemetri over sin opbevaringstid](#telemetri-over-sin-opbevaringstid).

OneUptime gemmer en måling af hver disk, og af hver anden grænse på siden Kapacitet, én gang i timen i 400 dage. Workers sletter ældre målinger.

For at give en disk, der bliver fyldt, mere plads skal du på Kubernetes hæve `clickhouse.persistence.size` (`clickhouseOperator.altinity.persistence.size` med Altinity-operatoren) og køre `helm upgrade`. På Docker Compose gør du disken større på den server, den kører på. Eller behold mindre telemetri: se [Giv ClickHouse mere plads](#giv-clickhouse-mere-plads).

## Ændr eller slå notifikationen fra

:::steps
### Åbn ClickHouse-siden
Åbn **OneUptime-tilstand** i Admin-dashboardet og derefter **ClickHouse**.

### Redigér kapacitetspolitikken
Vælg **Rediger kapacitetspolitik**. Slå **Underret ved høj kapacitet** fra, eller ændr **Tærskel for underretning (%)**, og gem derefter.
:::

- Når den er slået fra, sendes ingen e-mail og ingen besked om nedbrud om ClickHouses disk. **OneUptime-tilstand > Kapacitet** viser stadig, hvor fuld den er.
- Med en tærskel over 90 % sendes den anden e-mail og beskeden om nedbrud i stedet ved tærsklen.

## Giv ClickHouse mere plads

| Installation | Hvad du skal gøre |
| --- | --- |
| Kubernetes (Helm) | Hæv `clickhouse.persistence.size`, eller `clickhouseOperator.altinity.persistence.size` med Altinity-operatoren, og kør `helm upgrade`. Chartet gør volumet større på stedet, når dets storage class tillader det. |
| Docker Compose | Gør disken større på den server, Docker Compose kører på. ClickHouse gemmer sine data i volumet `clickhouse` på den disk. |
| Alle | Behold mindre telemetri: sænk dens opbevaringstid under **Projektindstillinger > Telemetri og APM > Dataopbevaring**. Se [Dataopbevaring](/docs/telemetry/data-retention). |

## Automatisk oprydning

Automatisk oprydning er slået fra, medmindre du slår den til på ClickHouse-siden.

Når den er slået til, sletter OneUptime permanent de ældste telemetripartitioner i hele klyngen, når en disk når udløseren for oprydning (90 %, medmindre den er ændret), indtil hver disk er tilbage på målet for oprydning (80 %, medmindre det er ændret). Slettet telemetri kan ikke hentes tilbage, medmindre du har en backup.

Hver kørsel står i **OneUptime-tilstand > Tilstandslog**, med hvor meget af den brugte plads på den mest fyldte disk der var telemetri. Når det meste var noget andet, som med Docker Compose, hvor PostgreSQL, images og backups ligger på samme disk, når oprydningen måske aldrig sit mål: [læg OneUptimes data på sin egen disk](/docs/installation/docker-compose#læg-oneuptimes-data-på-sin-egen-disk), eller fjern images fra tidligere udgivelser med `npm run cleanup`.

## Sæt dem fra din konfiguration

En server, der er installeret fra Helm eller Docker Compose, kan starte med disse indstillinger allerede sat. Sæt dem i Helm-chartets `clickhouseCapacity`-værdier eller i `config.env` for Docker Compose:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Helm-værdi | `config.env` | Hvad den tager |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` eller `false`. Slået til, medmindre `false` |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | En hel procent fra 1 til 100. 80, medmindre den er sat |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` eller `false`. Slået fra, medmindre `true` |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | En hel procent fra 1 til 100. 90, medmindre den er sat |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | En hel procent fra 1 til 100, lavere end udløseren. 80, medmindre den er sat |

- De læses én gang, når serveren er ny. Derefter har ClickHouse-siden indstillingerne og viser dem, der gælder.
- En værdi, der ændres i konfigurationen senere, anvendes ikke. Ændr den på siden.
- Hver værdi tjekkes, som siden tjekker den. En, der ville blive afvist, f.eks. et mål over udløseren, udelades, og serverens log siger hvorfor. De andre sættes stadig.
- Lad en værdi stå tom for at beholde OneUptimes standardværdi.

## Når ClickHouse afviser telemetri

Hver ClickHouse-tabel, OneUptime gemmer telemetri i, er replikeret, og ClickHouse Keeper koordinerer den, også på en enkelt server. Dér kører Keeper inde i ClickHouse og har sin log på ClickHouses disk, så en fuld disk kan stoppe Keeper. En tabel, hvis Keeper-session går tabt, bliver skrivebeskyttet, og ClickHouse afviser hver indsættelse i den, mens den stadig svarer. OneUptime-tilstands oversigt og `npm run doctor` siger det:

| Fund | Hvad det betyder |
| --- | --- |
| **ClickHouse afviste indsættelser** | I de seneste 10 minutter afviste ClickHouse telemetri og siger hvorfor: `NOT_ENOUGH_SPACE` (en fuld disk), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` eller `NO_ZOOKEEPER` (Keeper), `AUTHENTICATION_FAILED` (den tager ikke længere imod OneUptimes ClickHouse-adgangskode). Den siger også, om OneUptime har beholdt den telemetri for at gemme den, så snart ClickHouse tager imod den, eller om den ikke blev gemt. |
| **Skrivebeskyttede ClickHouse-tabeller** | De tabeller, ClickHouse holder skrivebeskyttede, efter navn. |
| **ClickHouse Keeper** | ClickHouse kan ikke nå Keeper. |
| **Distribuerede indsættelser i ClickHouse** | Telemetri, ClickHouse holder for sine shards og ikke kunne sende videre, med tabellen. |

Kør sætningerne nedenfor i `clickhouse-client`, og læs ClickHouses log for fejlen, på din installation:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Brug navnet på din release i stedet for `my-oneuptime`. Med Altinity-operatoren oplister `kubectl get pods` dens ClickHouse- og Keeper-pods.
:::

Sådan får du skrivebeskyttede tabeller tilbage:

:::steps
### Giv ClickHouse plads
Hvis en disk er fuld, så [giv ClickHouse mere plads](#giv-clickhouse-mere-plads) først.

### Tjek Keeper
På en enkelt server er Keeper ClickHouse selv: læs ClickHouses log for Keeper-fejlen. Med Altinity-operatoren skal du tjekke pods `<release>-clickhouse-keeper`.

### Genstart de skrivebeskyttede tabeller
Oplist dem i `clickhouse-client`, og genstart derefter hver af dem:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

Hvis ClickHouse siger, at en tabels metadata i Keeper er gået tabt, så kør `SYSTEM RESTORE REPLICA` på den i stedet.
:::

For telemetri, der holdes for dens shards, så læs, hvorfor den ikke kunne sendes videre:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

Ret det, `last_exception` nævner, f.eks. et shard, der er nede, en skrivebeskyttet tabel eller en fuld disk. ClickHouse sender så filerne af sig selv; `SYSTEM FLUSH DISTRIBUTED` på tabellen sender dem med det samme.

## Telemetri over sin opbevaringstid

ClickHouse sletter telemetri, der er over sin opbevaringstid, i sine merges i baggrunden: en dags rækker med samme opbevaringstid forsvinder sammen ved første midnat, efter at deres opbevaringstid slutter. Merges kan ikke køre på en næsten fuld disk, og en mislykket mutation kan holde dem tilbage. Så bliver telemetrien, og disken fyldes hurtigere, end indstillingerne for opbevaring tillader.

OneUptime-tilstand siger det, når ClickHouse stadig beholder telemetri, den skulle have slettet for mindst to dage siden, med tabellerne, deres partitioner og størrelsen. **OneUptime-tilstand > ClickHouse** viser, hvor meget af ClickHouses diske den fylder, med hver replikas kopi talt med, som **Over opbevaringstiden**.

- En partition tæller kun, når hele den er over sin opbevaringstid, på hver node. En dag, der stadig indeholder telemetri inden for sin opbevaringstid, på noget shard, tæller ikke.
- Det læses fra ClickHouses parts på hver node. Så længe en node ikke svarer, viser **Over opbevaringstiden** en tankestreg: det kan ikke afgøres.

Kør sætningerne nedenfor i `clickhouse-client` på din installation:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Brug navnet på din release i stedet for `my-oneuptime`. Med Altinity-operatoren oplister `kubectl get pods` dens ClickHouse- og Keeper-pods.
:::

Sådan frigør du den plads:

:::steps
### Lad ClickHouse udføre sine merges
Hvis en disk er næsten fuld, så [giv ClickHouse mere plads](#giv-clickhouse-mere-plads). Søg derefter i `clickhouse-client` efter en mutation, der er mislykkedes, og ret eller stop den:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### Anvend opbevaringstiden
Få ClickHouse til at anvende opbevaringstiden på hver partition, OneUptime-tilstand nævner, den ældste først. Den viser kommandoen for den ældste, med din database og klynge, f.eks.:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

Den sletter kun de rækker, der er over deres opbevaringstid. Følg den i `system.mutations`, indtil den er færdig:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### Eller slet partitionen
For at frigøre pladsen med det samme skal du i stedet slette partitionen på hver node. `max_partition_size_to_drop = 0` ophæver ClickHouses beskyttelse mod at slette en partition over 50 GB, kun for denne sætning:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## Næste trin

:::cards
- [Dimensionering og kapacitetsplanlægning](/docs/installation/sizing): Hvor meget disk ClickHouse har brug for.
- [Dataopbevaring](/docs/telemetry/data-retention): Hvor længe telemetri beholdes.
:::
