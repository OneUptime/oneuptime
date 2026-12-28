# ClickHouse-disk

ClickHouse sparar all telemetri på en server: dess loggar, mätvärden, spår, undantag och profiler. När en av dess diskar blir full slutar ClickHouse att spara telemetri. OneUptime kontrollerar varje ClickHouse-disk var femte minut och meddelar huvudadministratörerna innan en blir full.

:::cards
- [Vad du får veta](#vad-du-får-veta): Ett e-postmeddelande, sedan en avisering om avbrott.
- [När den blir full](#när-den-blir-full): Prognosen, och varje disks senaste 30 dagar.
- [Ändra eller stäng av meddelandet](#ändra-eller-stäng-av-meddelandet): En brytare på ClickHouse-sidan.
- [Ge ClickHouse mer utrymme](#ge-clickhouse-mer-utrymme): En större disk, eller mindre telemetri.
- [Automatisk rensning](#automatisk-rensning): Ta bort den äldsta telemetrin för att få plats.
- [Ange dem från din konfiguration](#ange-dem-från-din-konfiguration): Helm-värden eller `config.env`, för en ny server.
- [När ClickHouse avvisar telemetri](#när-clickhouse-avvisar-telemetri): Skrivskyddade tabeller, och Keeper.
- [Telemetri som passerat sin lagringstid](#telemetri-som-passerat-sin-lagringstid): Det som ClickHouse borde ha tagit bort, och hur du frigör det.
:::

## Vad du får veta

Den fullaste disken räknas: i ett kluster är det den fullaste disken av alla shards och repliker. Det gör också en disk som beräknas bli full inom 14 dagar, hur full den än är: se [När den blir full](#när-den-blir-full).

| Använd disk | Vad som händer |
| --- | --- |
| 80 %, tröskeln för meddelande | **OneUptime-hälsa > Kapacitet** visar **ClickHouse-disk** som nära sin gräns, med inställningen som ger den mer utrymme. Varje huvudadministratör får ett e-postmeddelande. |
| Beräknas bli full inom 14 dagar | Samma som vid tröskeln. E-postmeddelandet säger när disken blir full. |
| Beräknas bli full inom 3 dagar | Varje huvudadministratör får det andra e-postmeddelandet, markerat som kritiskt. |
| 90 % | Varje huvudadministratör får det andra e-postmeddelandet, markerat som kritiskt, och en avisering om avbrott via push och SMS, genom kanalerna som valts under **OneUptime-hälsa > Aviseringar om avbrott** i administratörspanelen. |
| 5 procentenheter under tröskeln (75 %) | Felfri igen. Nästa gång disken blir full får du veta det igen. |
| Under 85 % efter en avisering om avbrott | En avisering om avbrott säger att disken har utrymme igen. |

Varje e-postmeddelande skickas en gång. Aviseringen om avbrott som säger att disken har utrymme igen skickas inom 5 minuter, och varje annan högst en gång i timmen.

Det här är på för varje server, ny eller uppgraderad. När en server uppgraderas från en version där det var avstängt slås det på: se [Uppgradering](/docs/installation/upgrading#andra-ändringar-i-18).

## När den blir full

OneUptime beräknar när varje ClickHouse-disk blir full utifrån det som ClickHouse redan vet: hur mycket en dags telemetri tar på disken, under de senaste sju hela dagarna, och hur länge en dag av den sparas innan dess lagringstid tar bort den. En disk som fortfarande fylls upp till det som dess lagringstid behåller sägs därför inte bli full: telemetri som sparas i 15 dagar slutar att få disken att växa när dess första dag tas bort. Beräkningen gäller bara telemetri. Det som annars växer på disken, som PostgreSQL, avbildningar och säkerhetskopior med Docker Compose, räknas in i hur full disken är, och därmed i e-postmeddelandena vid 80 % och 90 %.

- **OneUptime-hälsa > Kapacitet** och **OneUptime-hälsa > ClickHouse** visar varje disks senaste 30 dagar och säger när den blir full, till exempel ”Med 40 GB per dag blir den full om ungefär 5 dagar”, eller var dess telemetri slutar växa, till exempel ”Telemetrin slutar växa när den når sin lagringstid. Då används ungefär 480 GB av 500 GB på disken, om inget annat på den växer”.
- **OneUptime-hälsa > Kapacitet** säger under **Kapacitetsplan** om disken har plats för en och en halv gånger så mycket som dess data planar ut vid, och den storlek som räcker: med det `helm upgrade` som anger den på Kubernetes, eller som den storlek serverns disk ska utökas till på Docker Compose.
- En disk som beräknas bli full inom 14 dagar är nära sin gräns, hur full den än är: varje huvudadministratör får e-postmeddelandet, som säger när den blir full, och OneUptime-hälsa visar ett fynd **ClickHouse-disk** med dagen. Inom 3 dagar får de det andra e-postmeddelandet, markerat som kritiskt, och fyndet är ett som ska åtgärdas. Aviseringen om avbrott via push och SMS skickas fortfarande vid 90 % använt.
- En ny server säger att det inte finns tillräckligt med historik ännu: prognosen behöver tre dagars telemetri på disken.
- Där ClickHouses parts inte kan läsas, till exempel på en nod som inte svarar, läser prognosen i stället diskens egna mätningar: medianen av dess förändringar från en dag till nästa under de senaste två veckorna.
- En tabell som innehåller telemetri som ClickHouse borde ha tagit bort beräknas behålla allt, eftersom dess lagringstid inte tillämpas: se [Telemetri som passerat sin lagringstid](#telemetri-som-passerat-sin-lagringstid).

OneUptime sparar en mätning av varje disk, och av varje annan gräns på sidan Kapacitet, en gång i timmen, i 400 dagar. Arbetarna tar bort äldre.

För att ge en disk som blir full mer utrymme höjer du på Kubernetes `clickhouse.persistence.size` (`clickhouseOperator.altinity.persistence.size` med Altinity-operatorn) och kör `helm upgrade`. På Docker Compose utökar du disken på servern som den körs på. Eller spara mindre telemetri: se [Ge ClickHouse mer utrymme](#ge-clickhouse-mer-utrymme).

## Ändra eller stäng av meddelandet

:::steps
### Öppna ClickHouse-sidan
Öppna **OneUptime-hälsa** i administratörspanelen och sedan **ClickHouse**.

### Redigera kapacitetspolicyn
Välj **Redigera kapacitetspolicy**. Stäng av **Meddela vid hög kapacitet**, eller ändra **Tröskel för meddelande (%)**, och spara sedan.
:::

- När det är avstängt skickas inget e-postmeddelande och ingen avisering om avbrott om ClickHouses disk. **OneUptime-hälsa > Kapacitet** visar fortfarande hur full den är.
- Med en tröskel över 90 % skickas det andra e-postmeddelandet och aviseringen om avbrott i stället vid tröskeln.

## Ge ClickHouse mer utrymme

| Installation | Vad du ska göra |
| --- | --- |
| Kubernetes (Helm) | Höj `clickhouse.persistence.size`, eller `clickhouseOperator.altinity.persistence.size` med Altinity-operatorn, och kör `helm upgrade`. Chartet utökar volymen på plats när dess lagringsklass tillåter det. |
| Docker Compose | Utöka disken på servern som Docker Compose körs på. ClickHouse sparar sina data i volymen `clickhouse`, på den disken. |
| Alla | Spara mindre telemetri: sänk dess lagringstid under **Projektinställningar > Telemetri och APM > Datalagring**. Se [Datalagring](/docs/telemetry/data-retention). |

## Automatisk rensning

Automatisk rensning är avstängd om du inte slår på den, på ClickHouse-sidan.

När den är på tar OneUptime permanent bort de äldsta telemetripartitionerna i hela klustret när en disk når utlösaren för rensning (90 % om den inte ändrats), tills varje disk är tillbaka på målet för rensning (80 % om det inte ändrats). Borttagen telemetri kan inte återställas om du inte har en säkerhetskopia.

Varje körning står i **OneUptime-hälsa > Hälsologg**, med hur mycket av det använda utrymmet på den fullaste disken som var telemetri. När det mesta var något annat, som med Docker Compose, där PostgreSQL, avbildningar och säkerhetskopior ligger på samma disk, når rensningen kanske aldrig sitt mål: [lägg OneUptimes data på en egen disk](/docs/installation/docker-compose#lägg-oneuptimes-data-på-en-egen-disk), eller ta bort avbildningarna från tidigare versioner med `npm run cleanup`.

## Ange dem från din konfiguration

En server som installerats med Helm eller Docker Compose kan starta med de här inställningarna redan gjorda. Ange dem i Helm-chartets `clickhouseCapacity`-värden, eller i `config.env` för Docker Compose:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Helm-värde | `config.env` | Tillåtna värden |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` eller `false`. På om inte `false` |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | En hel procentsats från 1 till 100. 80 om inget annat anges |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` eller `false`. Av om inte `true` |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | En hel procentsats från 1 till 100. 90 om inget annat anges |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | En hel procentsats från 1 till 100, lägre än utlösaren. 80 om inget annat anges |

- De läses en gång, när servern är ny. Därefter är det ClickHouse-sidan som håller inställningarna och visar de som gäller.
- Ett värde som ändras i konfigurationen senare tillämpas inte. Ändra det på sidan.
- Varje värde kontrolleras som sidan kontrollerar det. Ett som skulle avvisas, till exempel ett mål över utlösaren, utelämnas, och serverns logg säger varför. De andra anges ändå.
- Lämna ett värde tomt för att behålla OneUptimes standardvärde.

## När ClickHouse avvisar telemetri

Varje ClickHouse-tabell som OneUptime sparar telemetri i är replikerad, och ClickHouse Keeper samordnar den, även på en enskild server. Där körs Keeper inuti ClickHouse och har sin logg på ClickHouses disk, så en full disk kan stoppa Keeper. En tabell vars Keeper-session går förlorad blir skrivskyddad, och ClickHouse avvisar varje insättning i den medan ClickHouse fortfarande svarar. Översikten i OneUptime-hälsa, och `npm run doctor`, säger det:

| Fynd | Vad det betyder |
| --- | --- |
| **ClickHouse avvisade insättningar** | Under de senaste 10 minuterna avvisade ClickHouse telemetri, och säger varför: `NOT_ENOUGH_SPACE` (en full disk), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` eller `NO_ZOOKEEPER` (Keeper), `AUTHENTICATION_FAILED` (den godtar inte längre OneUptimes ClickHouse-lösenord). Den säger också om OneUptime har behållit den telemetrin för att spara den så snart ClickHouse tar emot den, eller om den inte sparades. |
| **Skrivskyddade ClickHouse-tabeller** | Tabellerna som ClickHouse håller skrivskyddade, med namn. |
| **Keeper för ClickHouse** | ClickHouse når inte Keeper. |
| **Distribuerade insättningar i ClickHouse** | Telemetri som ClickHouse håller för sina shards och inte kunde skicka vidare, med tabellen. |

Kör satserna nedan i `clickhouse-client`, och läs felet i ClickHouses logg, på din installation:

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

Använd namnet på din release i stället för `my-oneuptime`. Med Altinity-operatorn listar `kubectl get pods` dess ClickHouse- och Keeper-poddar.
:::

Så får du tillbaka skrivskyddade tabeller:

:::steps
### Ge ClickHouse utrymme
Om en disk är full [ger du ClickHouse mer utrymme](#ge-clickhouse-mer-utrymme) först.

### Kontrollera Keeper
På en enskild server är Keeper ClickHouse självt: läs Keeper-felet i ClickHouses logg. Med Altinity-operatorn kontrollerar du `<release>-clickhouse-keeper`-poddarna.

### Starta om de skrivskyddade tabellerna
Lista dem i `clickhouse-client` och starta sedan om var och en:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

Om ClickHouse säger att en tabells metadata i Keeper har gått förlorad kör du `SYSTEM RESTORE REPLICA` på den i stället.
:::

För telemetri som hålls för shards läser du varför den inte kunde skickas vidare:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

Åtgärda det som `last_exception` nämner, till exempel en shard som ligger nere, en skrivskyddad tabell eller en full disk. ClickHouse skickar sedan filerna av sig självt; `SYSTEM FLUSH DISTRIBUTED` på tabellen skickar dem direkt.

## Telemetri som passerat sin lagringstid

ClickHouse tar bort telemetri som passerat sin lagringstid i sina bakgrundssammanslagningar: en dags rader med samma lagringstid försvinner tillsammans, vid första midnatt efter att deras lagringstid har gått ut. Sammanslagningar kan inte köras på en nästan full disk, och en misslyckad mutation kan hålla tillbaka dem. Då ligger telemetrin kvar, och disken fylls snabbare än lagringstidsinställningarna tillåter.

OneUptime-hälsa säger till när ClickHouse fortfarande har kvar telemetri som borde ha tagits bort för minst två dagar sedan, med tabellerna, deras partitioner och storleken. **OneUptime-hälsa > ClickHouse** visar hur mycket av ClickHouses diskar den tar, med varje repliks kopia räknad, som **Utanför lagringstiden**.

- En partition räknas bara när hela den har passerat sin lagringstid, på varje nod. En dag som fortfarande innehåller telemetri inom sin lagringstid, på någon shard, räknas inte.
- Det läses från ClickHouses parts, på varje nod. Medan en nod inte svarar visar **Utanför lagringstiden** ett streck: det går inte att avgöra.

Kör satserna nedan i `clickhouse-client`, på din installation:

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

Använd namnet på din release i stället för `my-oneuptime`. Med Altinity-operatorn listar `kubectl get pods` dess ClickHouse- och Keeper-poddar.
:::

Så frigör du det utrymmet:

:::steps
### Låt ClickHouse slå samman
Om en disk är nästan full [ger du ClickHouse mer utrymme](#ge-clickhouse-mer-utrymme). Leta sedan i `clickhouse-client` efter en mutation som misslyckades, och åtgärda eller döda den:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### Tillämpa lagringstiden
Låt ClickHouse tillämpa lagringstiden på varje partition som OneUptime-hälsa nämner, den äldsta först. Den visar kommandot för den äldsta, med din databas och ditt kluster, till exempel:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

Det tar bara bort raderna som passerat sin lagringstid. Följ det i `system.mutations` tills det är klart:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### Eller ta bort partitionen
För att frigöra utrymmet direkt tar du i stället bort partitionen, på varje nod. `max_partition_size_to_drop = 0` häver ClickHouses skydd mot att ta bort en partition över 50 GB, bara för den här satsen:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## Nästa steg

:::cards
- [Dimensionering](/docs/installation/sizing): Hur mycket disk ClickHouse behöver.
- [Datalagring](/docs/telemetry/data-retention): Hur länge telemetri sparas.
:::
