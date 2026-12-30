# ClickHouse-disk

ClickHouse lagrer all telemetrien til en server: loggene, målingene, tracene, unntakene og profilene. Når en av diskene blir full, slutter ClickHouse å lagre telemetri. OneUptime sjekker hver ClickHouse-disk hvert femte minutt, og sier fra til hovedadministratorene før en av dem blir full.

:::cards
- [Hva du får beskjed om](#hva-du-får-beskjed-om): En e-post, deretter en varsling om brudd.
- [Når den blir full](#når-den-blir-full): Prognosen, og de siste 30 dagene for hver disk.
- [Endre eller slå av varslingen](#endre-eller-slå-av-varslingen): Én bryter på ClickHouse-siden.
- [Gi ClickHouse mer plass](#gi-clickhouse-mer-plass): En større disk, eller mindre telemetri.
- [Automatisk opprydding](#automatisk-opprydding): Slett den eldste telemetrien for å få plass.
- [Sett dem fra konfigurasjonen din](#sett-dem-fra-konfigurasjonen-din): Helm-verdier eller `config.env`, for en ny server.
- [Når ClickHouse avviser telemetri](#når-clickhouse-avviser-telemetri): Skrivebeskyttede tabeller, og Keeper.
- [Telemetri forbi oppbevaringstiden](#telemetri-forbi-oppbevaringstiden): Det ClickHouse burde ha slettet, og hvordan du frigjør det.
:::

## Hva du får beskjed om

Den fulleste disken teller: I en klynge er det den fulleste disken i noen shard eller replika. Det gjør også en disk som etter prognosen blir full innen 14 dager, uansett hvor full den er: se [Når den blir full](#når-den-blir-full).

| Disk brukt | Hva som skjer |
| --- | --- |
| 80 %, varslingsterskelen | **OneUptime-tilstand > Kapasitet** viser **ClickHouse-disk** som nær grensen sin, med innstillingen som gir den mer plass. Hver hovedadministrator får en e-post. |
| Blir full innen 14 dager etter prognosen | Det samme som ved terskelen. E-posten sier når disken blir full. |
| Blir full innen 3 dager etter prognosen | Hver hovedadministrator får den andre e-posten, merket som kritisk. |
| 90 % | Hver hovedadministrator får den andre e-posten, merket som kritisk, og en varsling om brudd via push og SMS, gjennom kanalene som er valgt under **OneUptime-tilstand > Varslinger om brudd** i Admin Dashboard. |
| 5 prosentpoeng under terskelen (75 %) | Frisk igjen. Neste gang disken fylles opp, får du beskjed igjen. |
| Under 85 % etter en varsling om brudd | En varsling om brudd sier at disken har plass igjen. |

Hver e-post sendes én gang. Varslingen om brudd som sier at disken har plass igjen, sendes innen 5 minutter, og enhver annen høyst én gang i timen.

Dette er på for alle servere, nye eller oppgraderte. En server som oppgraderes fra en utgivelse der det var av, slår det på: se [Oppgradering](/docs/installation/upgrading#andre-endringer-i-18).

## Når den blir full

OneUptime beregner når hver ClickHouse-disk blir full ut fra det ClickHouse allerede vet: hvor mye en dag med telemetri tar på disken, over de siste sju hele dagene, og hvor lenge en dag med telemetri blir liggende før oppbevaringen sletter den. En disk som fortsatt fylles opp til det oppbevaringen holder på, sies derfor ikke å bli full: Telemetri som beholdes i 15 dager, slutter å få disken til å vokse når den første dagen er slettet. Beregningen gjelder bare telemetri. Det som ellers vokser på disken, som PostgreSQL, images og sikkerhetskopier med Docker Compose, teller med i hvor full disken er, og dermed i e-postene ved 80 % og 90 %.

- **OneUptime-tilstand > Kapasitet** og **OneUptime-tilstand > ClickHouse** viser de siste 30 dagene for hver disk, og sier når den blir full, som «Med 40 GB per dag blir den full om omtrent 5 dager», eller hvor telemetrien på den slutter å vokse, som «Telemetrien slutter å vokse når den når oppbevaringstiden sin. Da er omtrent 480 GB av 500 GB på disken i bruk, hvis ingenting annet på den vokser».
- **OneUptime-tilstand > Kapasitet** sier, under **Kapasitetsplan**, om disken har plass til halvparten så mye til som dataene stabiliserer seg på, og hvilken størrelse som har det: med `helm upgrade` som setter den på Kubernetes, eller som størrelsen serverens disk skal utvides til på Docker Compose.
- En disk som etter prognosen blir full innen 14 dager, er nær grensen sin, uansett hvor full den er: Hver hovedadministrator får e-posten, som sier når den blir full, og OneUptime-tilstand viser et funn **ClickHouse-disk** med dagen. Innen 3 dager får de den andre e-posten, merket som kritisk, og funnet er et som må rettes. Varslingen om brudd via push og SMS sendes fortsatt ved 90 % brukt.
- En ny server sier at det ikke finnes nok historikk ennå: Prognosen trenger tre dager med telemetri på disken.
- Der ClickHouse-delene ikke kan leses, som på en node som ikke svarer, leser prognosen i stedet diskens egne målinger: medianen av endringene fra én dag til den neste de siste to ukene.
- En tabell som inneholder telemetri ClickHouse burde ha slettet, får en prognose om å beholde alt, siden oppbevaringen dens ikke blir brukt: se [Telemetri forbi oppbevaringstiden](#telemetri-forbi-oppbevaringstiden).

OneUptime tar en måling av hver disk, og av hver av de andre grensene på siden Kapasitet, én gang i timen, og beholder dem i 400 dager. Workerne sletter eldre målinger.

For å gi en disk som fylles opp, mer plass øker du `clickhouse.persistence.size` på Kubernetes (`clickhouseOperator.altinity.persistence.size` med Altinity-operatoren) og kjører `helm upgrade`. På Docker Compose utvider du disken på serveren den kjører på. Eller behold mindre telemetri: se [Gi ClickHouse mer plass](#gi-clickhouse-mer-plass).

## Endre eller slå av varslingen

:::steps
### Åpne ClickHouse-siden
Åpne **OneUptime-tilstand** i Admin Dashboard, og deretter **ClickHouse**.

### Rediger kapasitetspolicyen
Velg **Rediger kapasitetspolicy**. Slå av **Varsle ved høy kapasitet**, eller endre **Varslingsterskel (%)**, og lagre.
:::

- Når det er slått av, sendes ingen e-post og ingen varsling om brudd om disken til ClickHouse. **OneUptime-tilstand > Kapasitet** viser fortsatt hvor full den er.
- Med en terskel over 90 % sendes den andre e-posten og varslingen om brudd i stedet ved terskelen.

## Gi ClickHouse mer plass

| Installasjon | Hva du gjør |
| --- | --- |
| Kubernetes (Helm) | Øk `clickhouse.persistence.size`, eller `clickhouseOperator.altinity.persistence.size` med Altinity-operatoren, og kjør `helm upgrade`. Chartet utvider volumet på stedet når lagringsklassen tillater det. |
| Docker Compose | Utvid disken på serveren Docker Compose kjører på. ClickHouse lagrer dataene sine i volumet `clickhouse`, på den disken. |
| Alle | Behold mindre telemetri: Senk oppbevaringen under **Prosjektinnstillinger > Telemetri og APM > Dataoppbevaring**. Se [Dataoppbevaring](/docs/telemetry/data-retention). |

## Automatisk opprydding

Automatisk opprydding er av med mindre du slår den på, på ClickHouse-siden.

Når den er på, sletter OneUptime for godt de eldste telemetripartisjonene i hele klyngen så snart en disk når utløseren for opprydding (90 % med mindre den er endret), til hver disk er tilbake på målet for opprydding (80 % med mindre det er endret). Slettet telemetri kan ikke hentes tilbake med mindre du har en sikkerhetskopi.

Hver kjøring står i **OneUptime-tilstand > Tilstandslogg**, med hvor mye av den brukte plassen på den fulleste disken som var telemetri. Når det meste var noe annet, som med Docker Compose, der PostgreSQL, images og sikkerhetskopier ligger på samme disk, når oppryddingen kanskje aldri målet sitt: [legg OneUptimes data på en egen disk](/docs/installation/docker-compose#legg-oneuptimes-data-på-en-egen-disk), eller fjern imagene fra tidligere utgivelser med `npm run cleanup`.

## Sett dem fra konfigurasjonen din

En server som er installert med Helm eller Docker Compose, kan starte med disse innstillingene allerede satt. Sett dem i verdiene `clickhouseCapacity` i Helm-chartet, eller i `config.env` for Docker Compose:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Helm-verdi | `config.env` | Hva den tar |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` eller `false`. På med mindre `false` |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | En hel prosent fra 1 til 100. 80 hvis den ikke er satt |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` eller `false`. Av med mindre `true` |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | En hel prosent fra 1 til 100. 90 hvis den ikke er satt |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | En hel prosent fra 1 til 100, lavere enn utløseren. 80 hvis den ikke er satt |

- De leses én gang, når serveren er ny. Fra da av har ClickHouse-siden innstillingene og viser dem som gjelder.
- En verdi som endres i konfigurasjonen senere, tas ikke i bruk. Endre den på siden.
- Hver verdi sjekkes slik siden sjekker den. En som ville blitt avvist, som et mål over utløseren, utelates, og serverens logg sier hvorfor. De andre settes likevel.
- La en verdi stå tom for å beholde OneUptimes standardverdi.

## Når ClickHouse avviser telemetri

Hver ClickHouse-tabell OneUptime lagrer telemetri i, er replikert, og ClickHouse Keeper koordinerer det, også på én enkelt server. Der kjører Keeper inne i ClickHouse og har loggen sin på disken til ClickHouse, så en full disk kan stoppe Keeper. En tabell som mister Keeper-økten sin, blir skrivebeskyttet, og ClickHouse avviser hver innsetting i den mens den fortsatt svarer. Oversikten i OneUptime-tilstand, og `npm run doctor`, sier fra:

| Funn | Hva det betyr |
| --- | --- |
| **ClickHouse avviste innsettinger** | De siste 10 minuttene avviste ClickHouse telemetri, og sier hvorfor: `NOT_ENOUGH_SPACE` (en full disk), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` eller `NO_ZOOKEEPER` (Keeper), `AUTHENTICATION_FAILED` (den godtar ikke lenger OneUptimes ClickHouse-passord). Den sier også om OneUptime har beholdt den telemetrien for å lagre den så snart ClickHouse tar imot den, eller om den ikke ble lagret. |
| **Skrivebeskyttede ClickHouse-tabeller** | Tabellene ClickHouse holder skrivebeskyttet, etter navn. |
| **ClickHouse Keeper** | ClickHouse når ikke Keeper. |
| **Distribuerte innsettinger i ClickHouse** | Telemetri ClickHouse holder for shardene sine og ikke kunne sende videre, med tabellen. |

Kjør spørringene nedenfor i `clickhouse-client`, og les loggen til ClickHouse for feilen, på installasjonen din:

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

Bruk navnet på releasen din i stedet for `my-oneuptime`. Med Altinity-operatoren viser `kubectl get pods` ClickHouse- og Keeper-podene.
:::

Slik får du skrivebeskyttede tabeller tilbake:

:::steps
### Gi ClickHouse plass
Hvis en disk er full, [gir du ClickHouse mer plass](#gi-clickhouse-mer-plass) først.

### Sjekk Keeper
På én enkelt server er Keeper ClickHouse selv: Les loggen til ClickHouse for Keeper-feilen. Med Altinity-operatoren sjekker du podene `<release>-clickhouse-keeper`.

### Start de skrivebeskyttede tabellene på nytt
List dem opp i `clickhouse-client`, og start deretter hver av dem på nytt:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

Hvis ClickHouse sier at metadataene til en tabell i Keeper er tapt, kjører du i stedet `SYSTEM RESTORE REPLICA` på den.
:::

For telemetri som holdes for shardene, leser du hvorfor den ikke kunne sendes videre:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

Rett det `last_exception` nevner, som en shard som er nede, en skrivebeskyttet tabell eller en full disk. ClickHouse sender da filene av seg selv; `SYSTEM FLUSH DISTRIBUTED` på tabellen sender dem med en gang.

## Telemetri forbi oppbevaringstiden

ClickHouse sletter telemetri som er forbi oppbevaringstiden, i bakgrunnssammenslåingene sine: Radene for én dag med én oppbevaringstid går sammen, ved første midnatt etter at oppbevaringstiden deres er ute. Sammenslåinger kan ikke kjøre på en disk som er nesten full, og en mislykket mutasjon kan holde dem tilbake. Da blir telemetrien liggende, og disken fylles raskere enn innstillingene for oppbevaring tillater.

OneUptime-tilstand sier fra når ClickHouse fortsatt har telemetri den burde ha slettet for minst to dager siden, med tabellene, partisjonene deres og størrelsen. **OneUptime-tilstand > ClickHouse** viser hvor mye av diskene til ClickHouse den tar, med kopien på hver replika medregnet, som **Forbi oppbevaringstiden**.

- En partisjon teller bare når hele den er forbi oppbevaringstiden, på hver node. En dag som fortsatt har telemetri innenfor oppbevaringstiden, på en hvilken som helst shard, teller ikke.
- Den leses fra delene til ClickHouse, på hver node. Mens en node ikke svarer, viser **Forbi oppbevaringstiden** en strek: Det kan ikke avgjøres.

Kjør spørringene nedenfor i `clickhouse-client`, på installasjonen din:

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

Bruk navnet på releasen din i stedet for `my-oneuptime`. Med Altinity-operatoren viser `kubectl get pods` ClickHouse- og Keeper-podene.
:::

Slik frigjør du den plassen:

:::steps
### La ClickHouse slå sammen
Hvis en disk er nesten full, [gir du ClickHouse mer plass](#gi-clickhouse-mer-plass). Se deretter etter en mutasjon som feilet, i `clickhouse-client`, og rett eller avbryt den:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### Bruk oppbevaringen
La ClickHouse bruke oppbevaringen på hver partisjon OneUptime-tilstand nevner, den eldste først. Den viser kommandoen for den eldste, med databasen og klyngen din, som:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

Den sletter bare radene som er forbi oppbevaringstiden. Følg den i `system.mutations` til den er ferdig:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### Eller slett partisjonen
For å frigjøre plassen med en gang sletter du i stedet partisjonen, på hver node. `max_partition_size_to_drop = 0` opphever ClickHouses vern mot å slette en partisjon over 50 GB, bare for denne spørringen:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## Neste steg

:::cards
- [Dimensjonering](/docs/installation/sizing): Hvor mye disk ClickHouse trenger.
- [Dataoppbevaring](/docs/telemetry/data-retention): Hvor lenge telemetri beholdes.
:::
