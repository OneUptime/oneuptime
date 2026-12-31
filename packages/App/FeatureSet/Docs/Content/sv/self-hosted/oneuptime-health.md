# OneUptime-hälsa

OneUptime kontrollerar sig själv var 5:e minut: sina databaser, sina bakgrundsjobb, sina sonder, sin adress och sina inställningar. Det som kräver uppmärksamhet listas överst på **OneUptime-hälsa** i administratörspanelen, det allvarligaste först. På servern visar `npm run doctor` på Docker Compose, `docker compose -f compose.quickstart.yml run --rm doctor` på den fristående snabbstarten, och `helm test` och `diagnose.sh` på Kubernetes, samma fynd. Varje fynd länkar till sitt avsnitt på den här sidan, eller till guiden som täcker det i sin helhet.

:::cards
- [Innan du börjar](#innan-du-börjar): Var fynden listas, och kommandona som den här sidan använder.
- [Datalager som inte svarar](#datalager-som-inte-svarar): PostgreSQL, ClickHouse och Valkey.
- [PostgreSQL-hälsa](#postgresql-hälsa): Anslutningar, OneUptimes pool, låsväntan, långa transaktioner, tabell-bloat, transaktions-ID-ålder, disken och replikeringsplatser, läsrepliken, en anslutningspooler och PostgreSQL:s TLS-certifikat.
- [Valkeys hälsa](#valkeys-hälsa): Dess utrensningspolicy, minne, anslutningar och sparande till disk.
- [ClickHouse-hälsa](#clickhouse-hälsa): Avvisade infogningar, mutationer, delar, dess disk och dess schema.
- [Telemetri och klockor](#telemetri-och-klockor): Avvisad telemetri, och klockor som går olika.
- [Sonder](#sonder): Batching, ping, den syntetiska webbläsaren och repliker.
- [Adress och certifikat](#adress-och-certifikat): Besökarnas adresser, liveuppdateringar, proxyn framför OneUptime, TLS och din egen certifikatutfärdare.
- [Inställningar, licens och meddelanden](#inställningar-licens-och-meddelanden): Miljövariabler, startmigreringar, huvudadministratörernas tvåfaktorsautentisering, Enterprise-licensen, meddelandekanaler och anpassade kanaler, och Slack och Microsoft Teams.
- [Sett från värden och klustret](#sett-från-värden-och-klustret): Vad den schemalagda doctor-körningen hittade på servern eller i klustret, och när dess rapporter upphör.
- [Kontroller som inte kunde köras](#kontroller-som-inte-kunde-köras): När OneUptime inte kunde läsa det den kontrollerar.
- [Fynd med en egen guide](#fynd-med-en-egen-guide): Migreringar och uppgraderingar, bakgrundsjobb och schemalagda jobb, processer och versioner, ClickHouses avvisade infogningar och lagringstid, hemligheterna, heartbeat, nätverket, Twilios återanrop och uppdateringar.
:::

## Innan du börjar

Kommandon för Docker Compose körs på servern, i mappen som OneUptime installerades i. Kommandon för Kubernetes använder releasenamnet `my-oneuptime`, som i [Kubernetes och Helm](/docs/installation/kubernetes): sätt in ditt eget i stället, och lägg till `-n <namespace>` i varje kommando när OneUptime inte körs i kubectls aktuella namnrymd. De når den PostgreSQL, ClickHouse och Valkey som följer med OneUptime. Om du kör egna kör du samma frågor med din egen klient.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs -- app
```
@tab Fristående snabbstart
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

Kör dem bredvid `compose.quickstart.yml`. Snabbstartens doctor körs på OneUptimes egen avbildning, så den behöver varken arkivet eller Node.js: se [Fristående snabbstart](/docs/installation/docker-compose#fristående-snabbstart-ingen-kloning-ingen-nodejs).
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` skriver ut detsamma, och kontrollerar även poddarna, volymerna och ingressen: se [Felsökning](/docs/installation/kubernetes#felsökning).
:::

## Datalager som inte svarar

### PostgreSQL svarar inte

PostgreSQL innehåller projekt, monitorer, incidenter, statussidor och användare. Medan den inte svarar kan OneUptime varken läsa eller spara något. De vanliga orsakerna, den mest sannolika först: dess container eller podd har stannat eller startar om gång på gång, dess disk är full, lösenordet som OneUptime ansluter med är inte PostgreSQL:s, minnet tog slut, eller varje anslutning är upptagen.

När fyndet säger att PostgreSQL:s disk är full, se [PostgreSQL-disk](#postgresql-disk). När det säger att OneUptimes pool är full medan PostgreSQL svarar, så körs PostgreSQL: se [Anslutningspool för PostgreSQL](#anslutningspool-för-postgresql).

:::tabs
@tab Docker Compose
Se om den körs, och läs varför den stannade:

```bash
npm run ps
npm run logs -- postgres
df -h
```

En full disk: frigör utrymme på servern och kör sedan `npm start`. `password authentication failed` i loggen: sätt tillbaka `DATABASE_PASSWORD` i `config.env` till lösenordet som PostgreSQL skapades med och kör sedan `npm start`. Annars kör du `npm start` för att starta den igen.
@tab Kubernetes
Se om den körs, och läs varför den stannade:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` i `kubectl describe`: höj `postgresql.primary.resources.limits.memory` i dina Helm-värden. En full disk: höj `postgresql.primary.persistence.size`. Kör sedan `helm upgrade`. Med din egen PostgreSQL (`externalPostgres`) kontrollerar du att den körs och att det här klustret kan nå den.
:::

### ClickHouse svarar inte

ClickHouse innehåller loggar, mätvärden, spår och monitorresultat. Medan den inte svarar sparas inget av dem. Monitorer för loggar, mätvärden och spår väntar på den. Alla andra monitorer, incidenter och jourutlarmningar fortsätter. OneUptime startar också utan den och använder den så snart den svarar. De vanliga orsakerna: dess container eller podd har stannat, dess disk är full, eller minnet tog slut.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
df -h
```

En full disk: frigör utrymme på servern och slå på automatisk rensning på sidan **ClickHouse** i OneUptime-hälsa, och kör sedan `npm start`.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` i `kubectl describe`: höj `clickhouse.resources.limits.memory`. En full disk: höj `clickhouse.persistence.size`. Kör sedan `helm upgrade`.
:::

### Valkey svarar inte

Valkey innehåller OneUptimes cache, dess räknare för hastighetsgränser och dess lås, och förmedlar liveuppdateringarna. Så länge den inte svarar stannar liveuppdateringarna, och ingen kan logga in, eftersom försöken inte kan räknas. Monitorer, jourutlarmningar och de andra bakgrundsjobben fortsätter. OneUptime startar också utan den och använder den så snart den svarar. De vanliga orsakerna: dess container eller podd har stannat, minnet tog slut, eller lösenordet som OneUptime ansluter med är inte Valkeys.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Det sista kommandot svarar `PONG` när Valkey fungerar. Kör `npm start` för att starta den igen. Med en egen Valkey kontrollerar du att `VALKEY_HOST` i `config.env` pekar på den och att servern kan nå den.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`OOMKilled` i `kubectl describe pod`: höj `valkey.master.resources.limits.memory`, och kör sedan `helm upgrade`.
:::

## PostgreSQL-hälsa

### PostgreSQL-anslutningar

PostgreSQL närmar sig `max_connections`. När varje anslutning är upptagen avvisar den nya, och förfrågningar och bakgrundsjobb misslyckas.

OneUptime-hälsa räknar varje anslutning mot det antal som OneUptimes roll kan öppna, och bedömer antalet efter en och samma regel i sina fynd, på **Hälsa > Kapacitet** och i dess e-post, och i aviseringarna om avbrott. Från 80 % är det värt en titt: Kapacitet säger att den är nära gränsen och mejlar huvudadministratörerna. Från 90 % är det något att åtgärda: e-postmeddelandet från Kapacitet markeras som kritiskt, och en avisering om avbrott skickas. Aviseringen säger att det är över när antalet är tillbaka under 80 %.

:::tabs
@tab Docker Compose
Se vem som håller anslutningarna:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Kör PgBouncer: starta profilen `pgbouncer` i `docker-compose.scale.yml`, med `DATABASE_HOST=pgbouncer` och `DATABASE_PORT=6432` i `config.env`. Eller höj `POSTGRES_MAX_CONNECTIONS` i `config.env`. Kör sedan `npm start`.
@tab Kubernetes
Se vem som håller anslutningarna:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Sätt `pgbouncer.enabled: true` i dina Helm-värden. Eller höj PostgreSQL:s `max_connections` och sänk `deployment.databaseMaxOpenConnections`, anslutningarna som varje podd öppnar. Kör sedan `helm upgrade`.
:::

### Anslutningspool för PostgreSQL

Varje OneUptime-process öppnar högst ett bestämt antal anslutningar till PostgreSQL, sin pool: 50 som standard. Poolen var full när kontrollen började och när den slutade, och frågor väntade på en anslutning. En fråga som väntar för länge misslyckas. Långsamma eller blockerade frågor som håller sina anslutningar är den vanliga orsaken: **PostgreSQL-låsväntan** och **Långa transaktioner i PostgreSQL** namnger sessionerna som står i vägen, så åtgärda dem först. När frågorna från en process väntar tills de misslyckas säger dess fynd **PostgreSQL** att poolen är full medan PostgreSQL svarar, och den här åtgärden gäller för det också.

:::tabs
@tab Docker Compose
Se vilka containrar som håller anslutningar, i vilket tillstånd, och frågorna som har körts längst:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Om OneUptime behöver fler anslutningar sätter du `DATABASE_MAX_OPEN_CONNECTIONS` i `config.env` högre än 50, standardvärdet, så att alla containrars pooler ryms inom PostgreSQL:s `max_connections` (`POSTGRES_MAX_CONNECTIONS`). Kör sedan `npm start`.
@tab Kubernetes
Se vilka poddar som håller anslutningar, i vilket tillstånd, och frågorna som har körts längst:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Om OneUptime behöver fler anslutningar höjer du `deployment.databaseMaxOpenConnections` i dina Helm-värden, eller en komponents egen `databaseMaxOpenConnections`, så att alla poddars pooler ryms inom PostgreSQL:s `max_connections`. Kör sedan `helm upgrade`.
:::

### PostgreSQL-låsväntan

Frågor väntar på lås som andra frågor håller. Förfrågningar och bakgrundsjobb som behöver samma rader väntar med dem. Den vanliga orsaken är en enda lång transaktion, eller en fråga som lämnades igång av en process som stannade.

Sidan **PostgreSQL** i OneUptime-hälsa listar dem under **Låsväntan**, i varje utgåva: varje fråga som väntar, frågan som håller dess lås, och satserna som avslutar den. Kör dem med `psql`, som nedan: den första avbryter frågan, och den andra avslutar dess anslutning, vilket också avslutar en transaktion som lämnats öppen.

:::tabs
@tab Docker Compose
Lista varje väntande fråga, frågan som blockerar den, och hur länge den har väntat:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avsluta den blockerande frågan med dess `blocking_pid`, försiktigt först:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Lista varje väntande fråga, frågan som blockerar den, och hur länge den har väntat:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avsluta den blockerande frågan med dess `blocking_pid`, försiktigt först:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Långa transaktioner i PostgreSQL

En transaktion har varit öppen i mer än en timme, så vacuum kan inte ta bort de rader som den fortfarande kan se: tabeller och deras index växer, och frågor blir långsammare. OneUptimes egna sessioner kan inte hålla en öppen så länge. En annan klient till dess databas kan: en `psql` som lämnats öppen efter `BEGIN`, en lång `pg_dump`, ett rapportverktyg, en förberedd transaktion som ingen har committat, eller en replikeringsplats vars standby eller konsument har hamnat efter. Fyndet säger vilken: sessionen, med dess process-ID; den förberedda transaktionen, med dess gid; eller replikeringsplatsen. Efter 6 timmar, eller när den håller tillbaka vacuum med mer än 100 miljoner transaktions-ID:n, är det något att åtgärda. Låt en säkerhetskopiering eller en återställning bli klar om den inte har fastnat, och avsluta aldrig en session som kör en OneUptime-migrering: en som avbryts halvvägs börjar om vid nästa start.

:::tabs
@tab Docker Compose
Lista de transaktioner som varit öppna längst, och de förberedda transaktionerna:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avsluta sessionen som fyndet namnger med dess process-ID, vilket rullar tillbaka dess transaktion. Committa eller rulla tillbaka en förberedd transaktion med dess gid, som programmet som förberedde den skulle göra:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Ta bort en replikeringsplats vars standby eller konsument är borta så som [PostgreSQL-replikeringsplats](#postgresql-replikeringsplats) visar.
@tab Kubernetes
Lista de transaktioner som varit öppna längst, och de förberedda transaktionerna:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avsluta sessionen som fyndet namnger med dess process-ID, vilket rullar tillbaka dess transaktion. Committa eller rulla tillbaka en förberedd transaktion med dess gid, som programmet som förberedde den skulle göra:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Ta bort en replikeringsplats vars standby eller konsument är borta så som [PostgreSQL-replikeringsplats](#postgresql-replikeringsplats) visar.
:::

### Tabell-bloat i PostgreSQL

En tabell innehåller mer än en miljon döda rader, över en femtedel av dess levande rader, och vacuum har inte rensat den på ett dygn. Döda rader är det som uppdateringar och borttagningar lämnar efter sig tills vacuum tar bort dem: till dess växer tabellen och dess index, och frågorna som läser den blir långsammare. När något håller tillbaka vacuum namnger fyndet det: avsluta det först, så som [Långa transaktioner i PostgreSQL](#långa-transaktioner-i-postgresql) visar, eftersom vacuum inte kan ta bort en rad som fortfarande hålls kvar.

:::tabs
@tab Docker Compose
Se tabellerna med flest döda rader, när vacuum senast kördes på var och en, och om autovacuum är påslaget:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Kör vacuum på tabellen som fyndet namnger:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Om det händer igen kontrollerar du att autovacuum är påslaget, för PostgreSQL och för den tabellen.
@tab Kubernetes
Se tabellerna med flest döda rader, när vacuum senast kördes på var och en, och om autovacuum är påslaget:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Kör vacuum på tabellen som fyndet namnger:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Om det händer igen kontrollerar du att autovacuum är påslaget, för PostgreSQL och för den tabellen.
:::

### PostgreSQL transaktions-ID-ålder

PostgreSQL numrerar transaktioner, och måste frysa gamla rader innan numren tar slut. När autovacuum inte hinner med växer det äldsta transaktions-ID:t mot gränsen, där PostgreSQL slutar ta emot skrivningar för att skydda data. De vanliga orsakerna: autovacuum är avstängt eller för långsamt, eller en transaktion som har varit öppen länge hindrar det från att frysa rader.

:::tabs
@tab Docker Compose
Se åldern på varje databas, de äldsta tabellerna och transaktioner som förblir öppna:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avsluta en transaktion som har varit öppen i timmar med `pg_terminate_backend(<pid>)`, och frys de äldsta tabellerna:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Se åldern på varje databas, de äldsta tabellerna och transaktioner som förblir öppna:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Avsluta en transaktion som har varit öppen i timmar med `pg_terminate_backend(<pid>)`, och frys de äldsta tabellerna:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL-disk

PostgreSQL:s volym håller på att bli full, eller PostgreSQL avvisade en skrivning eftersom dess disk är full. Varje incident, larm, ändring av en monitors status och jourhändelse sparas i PostgreSQL. När dess disk är full avvisar den varje skrivning, och den stannar när den inte kan skriva sin WAL: OneUptime stannar med den. OneUptime räknar varje databas och WAL mot volymens storlek: värt en titt från 80 % använt, något att åtgärda från 90 %. **Hälsa > Kapacitet** mejlar också huvudadministratörerna. En avvisad skrivning rapporteras i 10 minuter efter den senaste, på alla installationer. När en replikeringsplats som ingenting använder håller kvar WAL på volymen namnger fyndet den: se [PostgreSQL-replikeringsplats](#postgresql-replikeringsplats).

:::tabs
@tab Docker Compose
Den medföljande PostgreSQL håller sina data i volymen `postgres`, på serverns egen disk, som fyndet **ClickHouse-disk** redan bevakar. Se hur full disken är, och vad som tar upp utrymmet:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Frigör utrymme på serverns disk, eller gör den större. När PostgreSQL har en egen disk sätter du `POSTGRES_VOLUME_SIZE_BYTES` i `config.env` till dess storlek (`500G`, `500Gi` eller byte) och kör `npm start`, så att OneUptime kan säga hur full den är. Sätt den igen när du gör disken större.
@tab Kubernetes
Chartet talar om storleken på PostgreSQL:s volym för OneUptime: `postgresql.primary.persistence.size` (25Gi som standard), eller `postgresOperator.cnpg.persistence.size` med CloudNativePG. För en egen PostgreSQL sätter du `externalPostgres.volumeSize` till storleken på dess disk. Se hur full volymen är, och om dess StorageClass kan göra den större:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Höj storleken i dina Helm-värden och kör `helm upgrade`: volymen växer på plats när dess StorageClass tillåter volymexpansion. Gör din egen PostgreSQL:s disk större där den körs, och sätt sedan `externalPostgres.volumeSize` till dess nya storlek.

Lagring som `local-path`, som k3s använder, `hostPath` eller NFS begränsar inte en volym till dess storlek: `df` ovan visar då disken under den, med mer plats än fyndet räknar med. Tala om storleken på den disken för OneUptime med `extraEnv` i dina Helm-värden, kör `helm upgrade`, och sätt den igen när du gör disken större:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

När ClickHouse också håller sina data på den disken bevakar fyndet **ClickHouse-disk** hela disken.
:::

### PostgreSQL-replikeringsplats

En replikeringsplats behåller varje WAL-segment som dess standby eller konsument inte har tagit emot än. När ingenting använder platsen längre, till exempel en standby som har tagits bort eller ett verktyg för säkerhetskopiering eller change data capture som har stannat, behåller den dem för alltid, och PostgreSQL:s disk blir full. Fyndet namnger en plats som ingenting använder och som behåller mer än 1 GB WAL, och kallar det något att åtgärda över 10 GB eller en femtedel av volymen. Ta bara bort den när ingenting behöver den längre. Om en standby eller ett verktyg fortfarande behöver den, starta det igen så att det kommer ikapp.

:::tabs
@tab Docker Compose
Lista platserna, om något använder var och en, och den WAL som var och en behåller:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Ta bort platsen som fyndet namnger:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Lista platserna, om något använder var och en, och den WAL som var och en behåller:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Ta bort platsen som fyndet namnger:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Med din egen PostgreSQL kör du samma satser med din egen klient.
:::

### PostgreSQL-läsreplika

OneUptime skickar skrivskyddade frågor till en läsreplika, och repliken svarar inte, så de går till primären i stället. Ingenting går förlorat, men primären gör allt arbete.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` och `DATABASE_READ_REPLICA_PORT` i `config.env` pekar ut repliken. Se vad de är, och varför appen inte kunde nå den:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
```

Starta repliken, eller rätta dess adress, och kör sedan `npm start`. För att sluta använda den tömmer du `DATABASE_READ_REPLICA_HOST` och kör `npm start`.
@tab Kubernetes
Med CloudNativePG pekar chartet OneUptime mot dess skrivskyddade Service när `postgresOperator.cnpg.instances` är mer än 1. Med din egen PostgreSQL pekar `externalPostgres.readReplica.host` och `externalPostgres.readReplica.port` ut repliken. Se om replikerna körs:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Starta repliken, eller rätta dess adress, och kör sedan `helm upgrade`. För att sluta använda den sätter du `postgresOperator.cnpg.readReplica.enabled: false`, eller tömmer `externalPostgres.readReplica.host`.
:::

### PostgreSQL-sessionsinställningar

Med `DATABASE_LOCK_TIMEOUT_MS` och `DATABASE_DISABLE_JIT` satta ber OneUptime PostgreSQL om `lock_timeout` och `jit=off` när den ansluter. En anslutningspooler framför PostgreSQL, till exempel din egen PgBouncer, tappade dem, så en fråga kan vänta på ett lås i all oändlighet.

:::tabs
@tab Docker Compose
Anslut via din pooler med din egen klient och kör `SHOW lock_timeout; SHOW jit;` för att se vad en session får. Sätt dem på databasen, så att varje session har dem vad poolern än tappar:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Eller lägg till `options` i `ignore_startup_parameters` i din PgBouncers konfiguration.
@tab Kubernetes
Chartets egen PgBouncer skickar redan vidare dem (`pgbouncer.ignoreStartupParameters`), och dess PostgreSQL levereras med `lock_timeout`. Med din egen pooler eller PostgreSQL sätter du dem på databasen:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

För en extern PostgreSQL kör du samma satser med din egen klient.
:::

### TLS-certifikat för PostgreSQL

OneUptime ansluter till PostgreSQL över TLS utan att kontrollera PostgreSQL:s certifikat. Anslutningen är krypterad, men den som kan ta sig in mellan dem kan utge sig för att vara databasen och läsa det som OneUptime skickar till den. När OneUptime kontrollerar certifikatet ansluter den bara när den CA du anger, eller en offentlig CA om du inte anger någon, har signerat det för den värd den ansluter till.

:::tabs
@tab Docker Compose
Se vad `config.env` begär:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Sätt `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, lägg den CA som signerade PostgreSQL:s certifikat i `DATABASE_SSL_CA` om inte en offentlig CA gjorde det, och kör `npm start`. När certifikatet inte godkänns ansluter OneUptime inte, och appens logg säger varför:

```bash
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
Se vad appen får från dina värden:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Sätt `externalPostgres.ssl.verify: true`, med den CA som signerade PostgreSQL:s certifikat i `externalPostgres.ssl.ca` om inte en offentlig CA gjorde det, och kör `helm upgrade`. När certifikatet inte godkänns ansluter OneUptime inte, och appen och migrate-jobbet loggar varför:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Valkeys hälsa

### Valkey-utrensningspolicy

Valkey rensar ut nycklar för att skapa utrymme när dess `maxmemory-policy` inte är `noeviction`. OneUptimes lås och räknare finns i Valkey, så den kan tappa ett lås eller en räknare utan förvarning.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

OneUptimes egen Valkey startar med `noeviction`. Med din egen sätter du `maxmemory-policy noeviction` i dess konfiguration.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

Chartets Valkey startar med `noeviction`: behåll det om du sätter `valkey.commonConfiguration`. Med din egen eller en hanterad Valkey sätter du `maxmemory-policy noeviction` där.
:::

### Valkey-minne

Valkey närmar sig sitt `maxmemory`, eller har inget. När den är full avvisar den skrivningar: ingen kan logga in, och telemetri avvisas.

OneUptime-hälsa bedömer det efter en och samma regel i sina fynd, på **Hälsa > Kapacitet** och i dess e-post, och i aviseringarna om avbrott. Från 70 % av `maxmemory` är det värt en titt: Kapacitet säger att den är nära gränsen och mejlar huvudadministratörerna. Från 85 % är det något att åtgärda: OneUptime avvisar då telemetri (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, som blir något att åtgärda från sin egen gräns när du sätter den lägre), e-postmeddelandet från Kapacitet markeras som kritiskt, och en avisering om avbrott skickas. Aviseringen säger att det är över när Valkey är tillbaka under 70 %. En Valkey utan `maxmemory` är också värd en titt: den växer tills dess server får slut på minne, och dödas då.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Höj `VALKEY_MAX_MEMORY` i `config.env` (`2gb` när den är tom), och kör sedan `npm start`. OneUptime sparar varken telemetri eller bakgrundsjobb där, så ta reda på vad som fyller den, till exempel ett annat program som använder samma Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Höj `valkey.master.resources.limits.memory` (Valkeys `maxmemory` är en andel av det), eller sätt `valkey.maxmemory`. Kör sedan `helm upgrade`.
:::

### Valkey-nyckelutrensningar

Valkey har rensat ut nycklar för att skapa utrymme, och med dem räknare för hastighetsbegränsning, lås eller cachade data. Det händer när utrensningspolicyn inte är `noeviction` och minnet är fullt. Åtgärda båda, som i [Valkey-utrensningspolicy](#valkey-utrensningspolicy) och [Valkey-minne](#valkey-minne).

Valkey räknar nycklarna som den har rensat ut sedan den startade. OneUptime-hälsa anger hur många den rensade ut under de senaste 30 minuterna, tillsammans med antalet sedan den startade: den sparar en avläsning av Valkeys räknare i Valkey med några minuters mellanrum och jämför dem. En halvtimme efter den senaste utrensningen försvinner fyndet, och aviseringen om avbrott med det, utan att Valkey startas om. Utan en tidigare avläsning räknas ett antal på en Valkey som startade för mindre än en timme sedan som nyligt; ett antal på en Valkey som har körts längre nämns inte, eftersom OneUptime inte kan veta när det hände.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep evicted_keys
```
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep evicted_keys
```
:::

### Valkey avvisade anslutningar

Valkey avvisade anslutningar eftersom den nådde `maxclients`. Varje anslutning från appen och arbetarna räknas.

Som med utrensade nycklar säger OneUptime-hälsa hur många den avvisade under de senaste 30 minuterna, och fyndet försvinner en halvtimme efter den senaste. Från 100 under den tiden är det något att åtgärda.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Kör färre `app`- och `worker`-containrar, eller höj `maxclients` i din egen Valkeys konfiguration.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Sänk det högsta antal repliker som appen, arbetaren och telemetriskrivaren skalar till, eller höj `maxclients` med `valkey.commonConfiguration`, och kör sedan `helm upgrade`.
:::

### Valkey-persistens

Valkey kunde inte skriva till sin disk. Tills den kan det kan den avvisa varje skrivning med ett `MISCONF`-fel. De vanliga orsakerna: en full disk, en volym den inte kan skriva till, eller en värd som inte låter den forka.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs -- valkey
df -h
```

Frigör utrymme på servern. Om loggen säger att forken misslyckades sätter du `vm.overcommit_memory = 1` på värden med `sysctl`. Kör sedan `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

En full volym: höj `valkey.master.persistence.size`, och kör sedan `helm upgrade`.
:::

### Valkey startade om

Valkey startades om det senaste dygnet: dess container eller pod startades om, stoppades på grund av sitt minne eller flyttades till en annan nod, eller så startades dess server om. Som standard sparar Valkey ingenting på disk, så den kommer tillbaka tom. Inget köat jobb går förlorat, eftersom OneUptimes köer finns i PostgreSQL. De cachar, räknare för hastighetsgränser och lås som Valkey innehöll skapar OneUptime på nytt efter hand, så åtgärden är att ta reda på varför den startade om.

Valkey kan behålla det den innehåller över en omstart, men det har ett pris: den skriver varje ändring till disk, i en append-only-fil som synkas varje sekund, vilket tar diskutrymme och ger lite fördröjning på en långsam disk. På Kubernetes sätts även dess minnesgräns lägre, för att lämna plats för att skriva om filen.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

För att behålla det Valkey innehåller över en omstart anger du `VALKEY_APPEND_ONLY=yes` i `config.env` och kör sedan `npm start`. Valkey startar om en gång för att slå på det, och den omstarten behåller inte det den innehöll.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

För att behålla det Valkey innehåller över en omstart anger du `valkey.master.persistence.enabled: true`, på en snabb disk, och kör sedan `helm upgrade`. Kubernetes låter inte en uppgradering lägga till en volym i Valkeys StatefulSet, så innan dess tar du bort StatefulSetet och låter dess podd fortsätta köras: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## ClickHouse-hälsa

### ClickHouse-infogningstryck

ClickHouse avvisar infogningar, så OneUptime håller tillbaka telemetri och dess arbetare väntar. De vanliga orsakerna: dess disk är nästan full, sammanslagningarna ligger efter ([Aktiva ClickHouse-delar](#aktiva-clickhouse-delar)), eller för många infogningar körs samtidigt.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```

Frigör diskutrymme, sänk sedan `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` i `config.env` så att färre infogningar körs samtidigt, och kör `npm start`.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Höj `clickhouse.persistence.size` när disken är nästan full, och sänk `app.telemetryFanInMaxConcurrentInserts` (och `worker.telemetryFanInMaxConcurrentInserts` med `worker.enabled`) så att färre infogningar körs samtidigt. Kör sedan `helm upgrade`.
:::

På sidan **ClickHouse** i OneUptime-hälsa visar **ClickHouse-kapacitet** diskarna och vad varje tabell innehåller, och **Mutationer och sammanslagningar** visar de sammanslagningar som pågår och inställningarna som begränsar infogningar och sammanslagningar.

### ClickHouse-mutationer

ClickHouse misslyckades med att köra mutationer: de `ALTER TABLE ... DELETE`- och `UPDATE`-satser som lagringstid och rensning använder. En misslyckad mutation görs om, och håller upp mutationerna efter den på dess tabell.

Sidan **ClickHouse** i OneUptime-hälsa listar dem under **Mutationer och sammanslagningar**, i varje utgåva: varje mutation som ClickHouse inte har slutfört, varför var och en misslyckades, och satsen som avbryter just den. Åtgärda det som fick den att misslyckas, ofta en full disk. För att avbryta en som inte kan lyckas kör du dess sats med `clickhouse-client`, som nedan.

:::tabs
@tab Docker Compose
Lista de misslyckade mutationerna, med varför var och en misslyckades:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Åtgärda det som `latest_fail_reason` anger, ofta en full disk. För att stoppa en mutation som inte kan lyckas sätter du in satsen som sidan visar mellan citattecknen:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Lista de misslyckade mutationerna, med varför var och en misslyckades:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Åtgärda det som `latest_fail_reason` anger, ofta en full disk. För att stoppa en mutation som inte kan lyckas sätter du in satsen som sidan visar mellan citattecknen:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### Aktiva ClickHouse-delar

Varje infogning skriver en del, och ClickHouse slår samman delar i bakgrunden. En partition med för många aktiva delar betyder att sammanslagningarna ligger efter; vid 300 avvisar ClickHouse infogningar i den. De vanliga orsakerna: många små infogningar, eller en ClickHouse som har för lite CPU eller diskhastighet för sina sammanslagningar.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime samlar redan infogningar av telemetri i batchar. Gör batcharna större och färre: sätt `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` i `config.env`, och kör sedan `npm start`. Då körs infogningarna en i taget, var och en med det som kommit in under tiden, och ny telemetri visas en eller två sekunder senare. Ge servern mer CPU om sammanslagningarna fortfarande ligger efter.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime samlar redan infogningar av telemetri i batchar. Gör batcharna större och färre när bara en podd tar emot telemetri: sätt `app.telemetryFanInMaxConcurrentInserts` till `1` (samma under `worker` med `worker.enabled`). Då körs infogningarna en i taget, var och en med det som kommit in under tiden, och ny telemetri visas en eller två sekunder senare. Med flera sådana poddar ska den stå kvar på `4`: ClickHouse samlar själv deras infogningar, och ett lägre tal kan ge fler delar. Ge ClickHouse mer CPU med `clickhouse.resources`. Kör sedan `helm upgrade`.
:::

### ClickHouse-disk

ClickHouses disk håller på att bli full. När den är full slutar ClickHouse spara telemetri.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Ge serverns disk mer utrymme, eller låt OneUptime behålla mindre: slå på automatisk rensning under **Kapacitetspolicy för ClickHouse** på sidan **ClickHouse** i OneUptime-hälsa, och förkorta lagringstiden för de projekt som skickar mest.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Höj `clickhouse.persistence.size` och kör `helm upgrade`: chartet gör volymen större på plats när dess lagringsklass tillåter det. Eller slå på automatisk rensning under **Kapacitetspolicy för ClickHouse** på sidan **ClickHouse** i OneUptime-hälsa.
:::

En disk som enligt prognosen snart blir full har samma åtgärd: [När den blir full](/docs/self-hosted/clickhouse-disk#när-den-blir-full) säger hur OneUptime gör prognosen.

### ClickHouse-schema

Varje uppgradering synkroniserar ClickHouses tabeller med versionens modeller. Synkroniseringen lägger bara till: en kolumn vars typ skiljer sig från modellen förblir som den är, och en materialiserad vy som den inte kan skapa utelämnas, så den telemetri som vyn fyller på slutar fyllas på. Sidan **Migreringar** i OneUptime-hälsa listar det som den senaste synkroniseringen inte kunde göra. En datamigrering i versionen kan fortfarande ändra det. När ingen återstår skapar du ett ärende på OneUptimes GitHub med det som sidan listar: att ändra en kolumn, eller bygga om en vy, är en datamigrerings jobb.

:::tabs
@tab Docker Compose
OneUptime synkroniserar schemat när den startar. Läs vad synkroniseringen loggade, och kolumnens typ i ClickHouse:

```bash
npm run logs -- app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Chartets migrate-jobb synkroniserar schemat, en gång för varje `helm upgrade`. Läs vad synkroniseringen loggade, och kolumnens typ i ClickHouse:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Med `migrate.enabled: false` synkroniserar app-poddarna det när de startar: läs `kubectl logs deploy/my-oneuptime-app --tail=2000` i stället.
:::

### Poster i granskningsloggen som inte sparades

En arbetare sparar varje post i granskningsloggen i ClickHouse, och försöker igen i ungefär ett dygn när ClickHouse avvisar den. Fyndet säger hur många poster, minst, som fortfarande inte är sparade: granskningsloggens kö behåller jobben som innehåller dem, de senaste 10 000 jobben, tills en huvudadministratör försöker igen eller kastar dem, och posterna finns inte sparade någon annanstans. Ta först reda på varför ClickHouse avvisar infogningar, till exempel en disk utan utrymme: se [När ClickHouse avvisar telemetri](/docs/self-hosted/clickhouse-disk#när-clickhouse-avvisar-telemetri). När den tar emot dem väljer du **Försök igen** under det här fyndet på första sidan av **OneUptime-hälsa** i administratörspanelen. **Kasta** tar bort dem för gott. Se [När poster i granskningsloggen inte kunde sparas](/docs/self-hosted/architecture#när-poster-i-granskningsloggen-inte-kunde-sparas).

:::tabs
@tab Docker Compose
`npm run doctor` säger hur många poster som inte är sparade, tills de har sparats eller kastats:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` säger hur många poster som inte är sparade, tills de har sparats eller kastats:

```bash
helm test my-oneuptime --logs
```
:::

## Telemetri och klockor

### Telemetri avvisad

OneUptime avvisar telemetri som den inte hinner med, och ber avsändarna försöka igen senare. Den avvisar alla projekts telemetri medan Valkey använder mer än `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` av sitt minne. Bufferten där telemetri väntar på ClickHouse har egna gränser: se [Telemetribufferten nästan full](#telemetribufferten-nästan-full). Monitorer fortsätter att kontrollera i båda fallen.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

För alla projekt: ge Valkey mer minne med `VALKEY_MAX_MEMORY` i `config.env`. OneUptime sparar varken telemetri eller bakgrundsjobb där, så ta reda på vad som fyller den, till exempel ett annat program som använder samma Valkey. För ett projekt: ställ in dess budgetar på dess sida **Intagningsbudgetar**. Kör sedan `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

För alla projekt: höj `valkey.master.resources.limits.memory`. OneUptime sparar varken telemetri eller bakgrundsjobb där, så ta reda på vad som fyller den, till exempel ett annat program som använder samma Valkey. För ett projekt: ställ in dess budgetar på dess sida **Intagningsbudgetar**. Kör sedan `helm upgrade`.
:::

### Telemetribufferten nästan full

Varje OneUptime-process som tar emot telemetri håller den i en buffert på sin egen disk tills ClickHouse lagrar den. När ClickHouse lagrar telemetri långsammare än den kommer in fylls bufferten: från 85 % avvisar processen alla projekts telemetri tills bufferten åter är under 68 %, och från halvfull avvisar den telemetrin från ett projekt som står för halva bufferten eller mer. Avsändarna ombeds försöka igen senare. Monitorer fortsätter att kontrollera i båda fallen.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Åtgärda först det som gör ClickHouse långsamt: [ClickHouse-infogningstryck](#clickhouse-infogningstryck) och [ClickHouse-disk](#clickhouse-disk) beskriver hur. För ett projekt som står för det mesta av bufferten: ställ in dess budgetar på dess sida **Intagningsbudgetar**. För att låta bufferten rymma mer medan ClickHouse kommer ikapp, höj `TELEMETRY_FANIN_MAX_PENDING_BYTES` i `config.env`: bufferten kan växa till fyra gånger värdet på disken. Kör sedan `npm start`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Åtgärda först det som gör ClickHouse långsamt: [ClickHouse-infogningstryck](#clickhouse-infogningstryck) och [ClickHouse-disk](#clickhouse-disk) beskriver hur. För ett projekt som står för det mesta av bufferten: ställ in dess budgetar på dess sida **Intagningsbudgetar**. Varje app-pod har en egen buffert: för att låta den rymma mer medan ClickHouse kommer ikapp, höj `app.telemetryFanInMaxPendingBytes`; bufferten kan växa till fyra gånger värdet på poddens disk. Kör sedan `helm upgrade`.
:::

### Klockorna går olika

Klockan i OneUptimes app och klockan i ett datalager skiljer sig åt. OneUptime jämför tiderna som båda skriver, så monitorer och sonder kan se försenade eller offline ut, och diagram kan sakna data. Slå på tidssynkronisering, med chrony eller systemd-timesyncd, överallt där en klocka går fel.

:::tabs
@tab Docker Compose
Containrar använder värdens klocka. Kontrollera den på servern, och på datalagrets värd om det körs någon annanstans:

```bash
timedatectl status
```

`System clock synchronized: no`: slå på tidssynkronisering, till exempel `sudo timedatectl set-ntp true`.
@tab Kubernetes
Poddar använder sin nods klocka. Jämför appens och varje datalagers klocka med din:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Slå på tidssynkronisering på varje nod vars klocka går fel, och på datalagrets värd om det körs utanför klustret.
:::

## Sonder

### Sond-batching

En sond kör många övervakningsarbetare som var och en hämtar få monitorer åt gången, så den frågar PostgreSQL efter arbete mycket oftare än den behöver. Färre arbetare som var och en hämtar fler monitorer kontrollerar lika många med färre frågor.

:::tabs
@tab Docker Compose
`config.env` ställer in de två sonder som OneUptime kör: höj `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (till exempel till `50`) och sänk `GLOBAL_PROBE_1_MONITORING_WORKERS`, och samma för `GLOBAL_PROBE_2_`. Kör sedan `npm start`. En sond som du kör själv läser `PROBE_MONITOR_FETCH_LIMIT` och `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Höj `probes.<name>.monitorFetchLimit` (till exempel till `50`) och sänk `probes.<name>.monitoringWorkers` i dina Helm-värden, och kör sedan `helm upgrade`. En sond som du kör själv läser `PROBE_MONITOR_FETCH_LIMIT` och `PROBE_MONITORING_WORKERS`.
:::

### Sond-ICMP-ping

Sonden kan inte skicka inbyggda ICMP-ping, så Ping-monitorer faller tillbaka eller misslyckas. En sond behöver capabilityn `NET_RAW`, eller ett `net.ipv4.ping_group_range` som omfattar dess användare.

Se [Vad en sond behöver för att pinga](/docs/probe/custom-probe#vad-en-sond-behöver-för-att-pinga).

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

OneUptimes sonder `probe-1` och `probe-2` får `NET_RAW`. Om fyndet nämner `no-new-privileges` är dina Compose-filer äldre än sondens avbildning: kör `npm run update`, som för båda till samma version. En sond som du kör själv: lägg till `--cap-add NET_RAW` i dess `docker run`, eller `cap_add: [NET_RAW]` i dess Compose-tjänst.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Chartet sätter sysctl-värdet `net.ipv4.ping_group_range` till `0 2147483647` för sina sonders poddar, så att de pingar utan kapabiliteten `NET_RAW`. Om en sond ändå inte kan pinga lägger du till det värdet i `probes.<name>.podSecurityContext.sysctls` i dina Helm-värden: en lista du anger där ersätter chartets.
:::

### Syntetisk webbläsare på sond

Sonden kan inte köra syntetiska webbläsarkontroller, eftersom ingen `browser-runner` svarar den. Webbläsarna körs i en andra container bredvid sonden. Fyndet säger vad sonden såg, och en syntetisk monitor som ingen annan sond kontrollerar kontrolleras inte förrän den svarar.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` startar `browser-runner` bredvid `probe-1`: kör det när listan inte har någon. När loggen säger att port 4100 används, sätt `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` i `config.env` till en ledig port och kör sedan `npm start`. En sond som du kör själv, eller `probe-2`, behöver en egen: se [Kör syntetiska monitorer](/docs/probe/custom-probe#kör-syntetiska-monitorer).
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

Chartet kör `browser-runner` i varje sonds pod. När podden inte har den containern är `probes.<name>.browserRunner.enabled` `false` i dina Helm-värden: sätt den till `true` och kör sedan `helm upgrade`. En sond som du kör själv behöver en egen: se [Kör syntetiska monitorer](/docs/probe/custom-probe#kör-syntetiska-monitorer).
:::

En sond som är äldre än 18.8 kör webbläsarna själv. Uppdatera den, eller ge den Chromium och minst 512 MiB `/dev/shm`.

### Sondreplikahälsa

Kopior av en sond har problem, så deras monitorer kontrolleras sent eller inte alls. Varje sorts problem är ett eget fynd: det namnger kopiorna efter värdnamn, och den enda inställningen för den sorten. Under **Sondrepliker** på sidan **Globala sonder** i OneUptime-hälsa listas varje kopia av varje ansluten sond med sitt värdnamn, sin version, när den senast rapporterade och vad som är fel på den.

- **Kasserade resultat**: sonden kunde inte lämna över kontrollresultat till OneUptime. OneUptime startade om eller gick inte att nå, eller svarade upptaget medan dess kö var full, och sondens logg säger vilket. Ingen inställning på sonden får tillbaka dem: åtgärda det, och starta sedan om sonden, eftersom räkningen löper från när den startade.
- **Syntetiska kontroller väntar**: den har fler syntetiska kontroller än den kör samtidigt. Låt den köra fler, och ge den minnet för dem: upp till 1,5 GiB var.
- **Enhetsavfrågningar väntar**: den avfrågar så många nätverksenheter samtidigt som den får. Låt den avfråga fler, och ge den CPU som räcker till det.
- **Ont om CPU**: den stannar upp, så dess kontroller kan få timeout och deras monitorer verka nere. Ge den mer CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
docker stats --no-stream
```

Ställ in dessa i `config.env` för `probe-1`, eller samma med `GLOBAL_PROBE_2_` för `probe-2`, och kör sedan `npm start`:

- Syntetiska kontroller väntar: höj `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. När den är satt ger `npm start` sonden ingen minnesgräns, så servern behöver minnet.
- Enhetsavfrågningar väntar: höj `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- Ont om CPU: sonderna har ingen CPU-inställning. Ge servern mer CPU, eller sänk `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Ställ in dessa i dina Helm-värden, och kör sedan `helm upgrade`:

- Syntetiska kontroller väntar: höj `probes.<name>.syntheticMonitorMaxConcurrency`, och `probes.<name>.browserRunner.resources.limits.memory` i samma mån, ungefär 1,5 GiB för var och en. Sonden kör så många samtidigt som ryms inom dess minnesgräns, upp till 4: så länge gränsen håller den till färre, höj gränsen.
- Enhetsavfrågningar väntar: höj `probes.<name>.networkDevicePollConcurrency`.
- Ont om CPU: höj `probes.<name>.resources.requests.cpu`, och dess CPU-gräns samtidigt om den har en.
:::

En sond som du kör själv läser `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` och `PROBE_MONITORING_WORKERS`.

### Sondens klocka

En global sonds klocka gick mer än 30 sekunder fel jämfört med OneUptimes när den hörde av sig, med så mycket som fyndet anger. Engångskoder som den skapar åt monitorer som loggar in med dem kan misslyckas, och tiderna den stämplar på sina kontroller är lika mycket fel. Efter fem minuter är det ett fynd att åtgärda. Slå på tidssynkronisering, med chrony eller systemd-timesyncd, där sonden körs.

:::tabs
@tab Docker Compose
OneUptimes sonder `probe-1` och `probe-2` använder serverns klocka. Kontrollera den:

```bash
timedatectl status
```

`System clock synchronized: no`: slå på tidssynkronisering, till exempel `sudo timedatectl set-ntp true`.
@tab Kubernetes
En sonds poddar använder sin nods klocka. Jämför sondens klocka med appens:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

Slå på tidssynkronisering på den nod vars klocka går fel.
:::

### Sondens internetåtkomst

En global sond nådde internet och förlorade sedan åtkomsten. När den startar, och var tionde minut, frågar den välkända webbplatser över HTTPS, via sina egna proxyinställningar, och sedan den tid som fyndet anger har den inte nått någon av dem. Tills den når dem igen håller den inne resultaten av sina misslyckade kontroller av offentliga adresser, så att deras monitorer behåller sin status i stället för att var och en öppnar en incident, och den rapporterar fortfarande sina kontroller av privata adresser. En körning med **Testa monitor** hålls aldrig inne. Återställ sondens väg ut till internet: dess brandväggsregler, dess proxy (`HTTP_PROXY`, `HTTPS_PROXY`), dess DNS-namnserver och dess NAT-gateway. En sond som inte har nått webbplatserna sedan den startade antas vara air-gapped, och rapporterar sina misslyckade kontroller som förut. En sond som du kör själv rapporterar dem alla med `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Om varje misslyckad kontroll av en offentlig adress ska rapporteras i stället för att hållas inne medan en global sond är offline sätter du `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` i `config.env` (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` för `probe-2`) och kör `npm start` med Docker Compose, eller sätter `probes.<name>.holdResultsWhenOffline: false` i dina Helm-värden och kör `helm upgrade` på Kubernetes. I ett nätverk som avsiktligt hålls borta från internet stänger du av själva kontrollen på samma ställen, med `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` eller `probes.<name>.internetAccessCheckEnabled: false`: sonden frågar då ingen av de här webbplatserna, och det här fyndet visas inte för den.

Sondens logg säger när den förlorade sin åtkomst, varför, och när den nådde internet igen:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### Sondernas samstämmighet

En global sond misslyckades med de flesta av sina kontroller av monitorer som andra sonder såg uppe de senaste 10 minuterna, så det är troligare att felet ligger i vägen från den här sonden till de monitorerna än i monitorerna själva. Bara monitorer som två eller fler sonder kontrollerar räknas. Jämför vad den här sonden kan nå med vad de andra sonderna kan: dess brandväggsregler, proxy, DNS-namnserver och vägar till de monitorernas adresser. Dess logg säger varför varje kontroll misslyckades:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### En global sond slutade rapportera

En global sond har inte rapporterat sedan den tid som fyndet anger, medan en annan global sond fortfarande rapporterar. Dess monitorer kontrolleras bara av sina andra sonder, och en monitor som ingen annan sond kontrollerar kontrolleras inte alls: fyndet säger hur många av varje. De vanliga orsakerna: dess container eller podd har stannat eller startar om gång på gång, den kan inte nå OneUptimes adress, eller servern känner inte längre igen dess nyckel. Om du inte längre kör den flyttar du dess monitorer till en annan global sond med **Flytta monitorer** under **Inställningar > Globala sonder**, och tar sedan bort den där.

:::tabs
@tab Docker Compose
Se om den körs, och läs varför den stannade:

```bash
npm run ps
npm run logs -- probe-1
```

Kör sedan `npm start` för att starta den igen. För den andra sonden använder du `probe-2`.
@tab Kubernetes
Se om den körs, och läs varför den stannade:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Starta den sedan igen med `kubectl rollout restart deploy/my-oneuptime-probe-one`. Varje sond under `probes` i Helm-värdena körs som `my-oneuptime-probe-<key>`.
:::

## Adress och certifikat

**Nätverk och domäner**, under **OneUptime-hälsa** i administratörspanelen, visar på en sida det som det här avsnittet kontrollerar, med åtgärden för varje sak som misslyckas: din adress öppnad så som besökare öppnar den (dess namn, värdnamnet och HTTPS som den når OneUptime med, WebSockets, förfrågningar på 50 MB, OTLP över gRPC, HSTS och certifikatet som folk får), hur OneUptime skiljer besökarnas adresser åt, hur många anpassade domäner projekten har, hur många av deras certifikat som inte förnyas eller går ut, och varför, och varje tjänst utanför servern som dess inställningar använder, nådd direkt eller via din utgående proxy. Den frågar bara de värdar som dina inställningar namnger. Den räknar de anpassade domänerna utan att namnge någon: varje domän hör till sitt projekt, vars **Inställningarnas hälsa** säger vad som är fel. När du öppnar sidan visas vad kontrollerna senast hittade, och den kör dem om ingen har körts det senaste dygnet; **Kör igen** kör dem nu. **Kopiera för supporten** kopierar alltihop, och supportpaketet innehåller detsamma i `networkAndDomains`.

### Delad besöksadress

Flera personer loggade in från en och samma privata nätverksadress. OneUptime räknar en besökare efter adressen, så den räknar dem som en: en persons misslyckade inloggningar kan låsa ute de andra. Oftast är det något framför OneUptime som lämnar över varje besökare till den från sin egen adress. Ingenting behöver ändras om de här personerna delar en dator eller ett VPN.

En egen proxy kan skicka vidare varje besökares adress, men OneUptime kan bara lita på den så länge proxyn är den enda vägen in: den som når OneUptime förbi proxyn väljer själv vilken adress OneUptime ser. Gör därför först proxyn till den enda vägen in, och räkna sedan in den.

:::tabs
@tab Docker Compose
Utan en egen proxy är det Docker: den lämnar över alla som kommer över IPv6 till OneUptime från en och samma adress. Slå på IPv6 för OneUptimes nätverk, så som [Besökarnas adresser](/docs/installation/docker-compose#besökarnas-adresser) visar.

Bakom en egen proxy på den här servern publicerar du OneUptimes portar bara på loopback-adressen, så att besökare bara når den via proxyn. Räkna sedan in proxyn:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` räknar in din proxy och OneUptimes ingress: lägg till en för varje ytterligare proxy som lägger till i `X-Forwarded-For`, till exempel ett CDN. Kör sedan `npm start`. Med proxyn på en annan maskin låter du bara proxyn nå portarna 80 och 443, med din brandvägg. [Använd din egen omvända proxy](/docs/installation/docker-compose#använd-din-egen-omvända-proxy) har varje steg. En lastbalanserare som själv avslutar varje anslutning, till exempel DigitalOceans eller Hetzners, lägger inte till någon `X-Forwarded-For`: låt den skicka PROXY-protokollet, och sätt `INGRESS_PROXY_PROTOCOL=true` med dess adresser i `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, så som [Bakom en lastbalanserare som skickar PROXY-protokollet](/docs/installation/docker-compose#bakom-en-lastbalanserare-som-skickar-proxy-protokollet) visar.
@tab Kubernetes
Med chartets gateway-Service som `LoadBalancer` eller `NodePort` behåller du varje besökares adress på vägen till gatewayen. Ställ in detta i dina Helm-värden, och kör sedan `helm upgrade`:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Bakom din egen ingress-controller (`ingress.enabled`) sätter du i stället `externalTrafficPolicy: Local` på controllerns egen Service. Chartet gör gatewayens Service intern, så att controllern är den enda vägen in, och sätter `trustedProxyHops` för controllerns klass.

En lastbalanserare som själv avslutar anslutningen, till exempel en AWS Classic Load Balancer, visar sin egen adress oavsett policy: låt den skicka PROXY-protokollet, och sätt `nginx.proxyProtocol.enabled: true` med dess adresser i `nginx.proxyProtocol.trustedAddresses`, så som [Bakom en lastbalanserare som skickar PROXY-protokollet](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) i chartets guide visar; eller sätt en ingress-controller som läser PROXY-protokollet framför, och låt besökarna komma in via chartets Ingress. Höj inte `trustedProxyHops` för att kompensera för en delad adress: bortom de proxyer som en besökare verkligen passerar läser den en post som besökaren själv skriver.
:::

### Liveuppdateringar

Sidor uppdateras av sig själva via en anslutning till `/realtime/socket`. En proxy framför OneUptime som inte skickar vidare huvudena `Upgrade` och `Connection` stoppar WebSockets; en som stänger anslutningar som förblir öppna klipper av dem; en som sprider en sidas long polling-förfrågningar över flera App-servrar förstör reservvägen. När ingen av ett helt dygns anslutningar hade en WebSocket säger OneUptime att en proxy framför den blockerar WebSockets, med åtgärden för den proxy som [adresskontrollen](#proxyn-framför-oneuptime) senast namngav; en enda WebSocket-anslutning tar bort fyndet.

:::tabs
@tab Docker Compose
Din proxy måste skicka vidare huvudena `Upgrade` och `Connection` för `/realtime/socket`, och hålla anslutningar öppna längre än en minut. [Konfigurera proxyn](/docs/installation/docker-compose#konfigurera-proxyn) har inställningarna för Caddy, NGINX och Traefik.
@tab Kubernetes
OneUptimes gateway skickar vidare WebSockets. Bakom din egen ingress-controller höjer du dess tidsgränser för läsning och sändning till över en minut, och låter den skicka vidare WebSockets: se [Liveuppdateringar når inte webbläsaren](/docs/installation/kubernetes#liveuppdateringar-når-inte-webbläsaren).
:::

### Proxyn framför OneUptime

`npm run doctor` och `diagnose.sh` låter OneUptime öppna adressen som folk öppnar, genom det som står framför den, så som webbläsare och exportörer gör. Varje sak som inte kommer igenom är ett fynd, med raden att ändra i den proxy som svarade:

- **Värdnamnet.** OneUptime skiljer sin egen adress, statussidor och anpassade domäner åt med huvudet `Host`, så proxyn måste skicka vidare det som webbläsaren skickade. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** En proxy som terminerar TLS måste skicka `X-Forwarded-Proto: https`, annars skriver OneUptime `http://`-länkar och behåller inte inloggningscookies över HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Liveuppdateringar öppnar en WebSocket på `/realtime/`. Utan en faller sidorna tillbaka på long polling, som är långsammare och kräver att varje sidas förfrågningar når samma App-server. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` och `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, under **Network**.
- **Förfrågningar på 50 MB.** OneUptime tar emot förfrågningar på upp till 50 MB: bilagor, sonders skärmbilder, telemetribatcher. Nginx avvisar mer än 1 MB om den inte ställs in för det: `client_max_body_size 50M;`. ingress-nginx: annoteringen `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP över gRPC.** Inget att ändra om inte exportörer skickar OTLP över gRPC till den här adressen. Då måste proxyn tala HTTP/2 och vara inställd så som [Genom din egen proxy](/docs/installation/docker-compose#genom-din-egen-proxy) beskriver.

OneUptime känner igen proxyn på dess svar: dess huvuden `Server` och `Via`, och dess felsidor. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare samt AWS:s och Google Clouds lastbalanserare får var och en sin egen rad; alla andra får raderna för de vanliga. Kontrollen skickar ungefär 55 MB genom proxyn, och OneUptime behåller inget av det. En `HOST` som är serverns egen, till exempel `localhost`, kontrolleras inte.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Ändra raden som ett fynd namnger i din proxy, ladda om proxyn och kör sedan `npm run doctor` igen. [Konfigurera proxyn](/docs/installation/docker-compose#konfigurera-proxyn) har konfigurationer för Caddy och Nginx som släpper igenom allt. Utan en egen proxy är det OneUptimes ingress som svarar, och den släpper igenom allt.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` kör kontrollen från en app-podd, genom det som står framför releasen: [Kontrollera din installation](/docs/installation/kubernetes#kontrollera-din-installation) visar hur du hämtar det. Chartets gateway släpper igenom allt, och det gör även en ingress-controller av klassen `nginx` (`ingress.enabled`), med de annoteringar som chartet sätter på sin Ingress. För en annan klass lägger du till det som dess controller behöver i `ingress.annotations` i dina Helm-värden, och kör sedan `helm upgrade` och `diagnose.sh` igen. En lastbalanserare eller ett CDN framför klustret ställs in i sin egen konsol.
:::

### TLS-certifikat

Certifikatet för en av OneUptimes domäner har gått ut, så webbläsare avvisar det. OneUptime förnyar själv de certifikat den fick från Let's Encrypt; när förnyelsen misslyckas är de vanliga orsakerna en DNS-post som inte längre pekar på servern, eller portarna 80 och 443 som Let's Encrypt inte kan nå.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Peka domänens DNS-post på servern, öppna portarna 80 och 443 mot internet, och kör sedan `npm start`.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Peka domänens DNS-post på klustrets lastbalanserare, och låt Let's Encrypt nå portarna 80 och 443. Med cert-manager säger `kubectl describe certificate` varför det inte förnyades.
:::

### Certifikat för anpassade domäner

OneUptime kan inte förnya certifikaten för vissa projekts anpassade domäner, och orsaken finns på den här servern: port 80 är stängd mot internet, servern når inte Let's Encrypt, eller dess Let's Encrypt-konto har nått en gräns. Problemet visas när förnyelserna har misslyckats i ett dygn och ett certifikat har under tre veckor kvar, så det finns tid innan webbläsare avvisar domänen. En domän som misslyckas av en egen orsak, till exempel sin DNS-post, räknas inte: dess projektägare får ett e-postmeddelande i stället.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

Öppna port 80 mot internet, i serverns brandvägg och hos din molnleverantör, och låt den nå OneUptime: en proxy framför måste släppa igenom `/.well-known/acme-challenge/`. Låt servern nå `acme-v02.api.letsencrypt.org` över HTTPS.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Låt Let's Encrypt nå port 80 på klustrets lastbalanserare, och låt en proxy framför OneUptime släppa igenom `/.well-known/acme-challenge/`. Låt OneUptimes poddar nå `acme-v02.api.letsencrypt.org` över HTTPS.
:::

Det finns inget att starta om: OneUptime försöker själv igen, senast sex timmar efter det senaste försöket. **Nätverk och domäner** räknar de anpassade domäner som fortfarande inte förnyas, efter orsak.

### TLS-certifikatverifiering

`NODE_TLS_REJECT_UNAUTHORIZED=0` stänger av certifikatkontrollen för varje HTTPS-anslutning som OneUptime gör, så vem som helst i nätverket kan läsa och ändra det den skickar. Lita i stället på den certifikatutfärdare som ditt nätverk använder, med en enda inställning: [Lita på din egen certifikatutfärdare](/docs/self-hosted/private-network-access#lita-på-din-egen-certifikatutfärdare) har varje steg.

:::tabs
@tab Docker Compose
Ta bort `NODE_TLS_REJECT_UNAUTHORIZED` från den `docker-compose.override.yml` som sätter den: `config.env` skickar varken den eller `NODE_EXTRA_CA_CERTS` till någon container. Lägg din certifikatutfärdares certifikat i en PEM-fil på servern, och ange den med `TRUSTED_CA_CERTIFICATES_FILE` i `config.env`. Kör sedan `npm start`.
@tab Kubernetes
Sätt `ssl.skipVerification` till `false`, och ta bort `NODE_TLS_REJECT_UNAUTHORIZED` från alla `extraEnv`. Ange din certifikatutfärdares certifikat i `ssl.trustedCaBundle`, som monterar det i varje podd som kör OneUptimes kod. Kör sedan `helm upgrade`.
:::

### Din egen certifikatutfärdare

OneUptime litar på de egna certifikatutfärdare som du ger den, utöver de offentliga: för ett SMTP-relä, en SSO-leverantör, en webhook, en övervakad webbplats eller en proxy som inspekterar TLS. Fyndet säger att filen med dem inte kunde läsas eller inte innehåller något certifikat, så att OneUptime avvisar servrarna de signerade, eller att en av dem snart går ut eller har gått ut.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

Det andra kommandot listar certifikaten i filen som `TRUSTED_CA_CERTIFICATES_FILE` anger: varje certifikats utgångsdatum, sedan dess subjekt. Lägg dina certifikatutfärdares certifikat i den filen som PEM, förnyade inräknade, och låt alla läsa den (`chmod 644`). Starta sedan om OneUptime: `npm stop`, sedan `npm start`. `npm run doctor` kontrollerar också filen.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

Det sista kommandot listar certifikaten i CA-paketet: varje certifikats utgångsdatum, sedan dess subjekt; med `ssl.trustedCaBundle.pem` lägger du själv in dem i `ca.pem`; med en annan nyckel än `ca.crt` anger du den i stället för `ca\.crt`. Lägg dina certifikatutfärdares certifikat i CA-paketet som PEM, förnyade inräknade. Kör sedan `helm upgrade`, och starta om OneUptimes poddar när CA-paketet är en egen ConfigMap eller Secret: de läser det när de startar.
:::

[Lita på din egen certifikatutfärdare](/docs/self-hosted/private-network-access#lita-på-din-egen-certifikatutfärdare) har varje steg.

## Inställningar, licens och meddelanden

### Miljökonfiguration

En inställning som OneUptime läste vid start har ett värde den inte kan använda, så den föll tillbaka på standardvärdet. Fyndet namnger varje inställning.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Rätta värdet i `config.env`: ett tal där ett tal förväntas, `true` eller `false` för en växel. Kör sedan `npm start`.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Rätta värdet i dina Helm-värden, och kör sedan `helm upgrade`.
:::

### Startmigrering

Varje gång OneUptime startar, och i varje migrate-jobb på Kubernetes, tillämpar dess startmigreringar det som miljön anger, till exempel LLM-leverantören i `GLOBAL_LLM_PROVIDER_*`. En som misslyckas hoppas över så att OneUptime ändå startar, och det den tillämpar har inte tillämpats. Dess fel, på sidan **Migreringar** i OneUptime-hälsa och i loggen, säger vad som ska åtgärdas, oftast en inställning. Fyndet försvinner när migreringen körs utan att misslyckas.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

Rätta inställningen i `config.env`, och kör sedan `npm start`: OneUptime kör sina startmigreringar när den startar.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Rätta värdet i dina Helm-värden och kör `helm upgrade`, eller, när inget värde ändras, starta om app-poddarna: var och en kör startmigreringarna när den startar.
:::

### Tvåfaktorsautentisering för huvudadministratörer

En huvudadministratör kan ändra varje inställning på den här servern och hantera varje projekt och användare, så ett stulet lösenord skulle räcka för att ta över den. Fyndet namnger varje huvudadministratör som loggar in med bara ett lösenord. Var och en av dem aktiverar själv tvåfaktorsautentisering i sin egen profil i instrumentpanelen, så som [Slå på tvåfaktorsautentisering](/docs/introduction/your-account#slå-på-tvåfaktorsautentisering) visar. Eller slå på **Kräv tvåfaktorsautentisering av alla huvudadministratörer** under **Admin Dashboard > Inställningar > Autentisering**: då konfigurerar var och en av dem en autentiseringsapp eller en säkerhetsnyckel nästa gång de loggar in. Tills alla har gjort det namnger fyndet ingen: det säger hur många som återstår, och du behöver inte göra något. Huvudadministratörer vars konton skapades av enkel inloggning utelämnas: deras identitetsleverantör ber om den andra faktorn.

:::tabs
@tab Docker Compose
`npm run doctor` namnger de huvudadministratörer som fortfarande loggar in med bara ett lösenord. Kör det igen när de har slagit på tvåfaktorsautentisering:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` namnger de huvudadministratörer som fortfarande loggar in med bara ett lösenord. Kör det igen när de har slagit på tvåfaktorsautentisering:

```bash
helm test my-oneuptime --logs
```
:::

### Enterprise-licens

Enterprise-licensen har gått ut eller är inte giltig, så Enterprise Editions funktioner är begränsade. Öppna **Inställningar > Licens** i administratörspanelen för att se den, och förnya eller ersätt den där. Community-funktionerna fortsätter att fungera.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### Meddelandekanal

Aviseringar via en av serverns meddelandekanaler, till exempel WhatsApp eller Telegram, misslyckas, med det fel som fyndet anger. Kontrollera kanalens inloggningsuppgifter på dess sida under **Inställningar** i administratörspanelen, och skicka ett testmeddelande därifrån.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### Anpassad kanal

Jourlarm via en av serverns anpassade kanaler har inte kommit fram sedan den tid som fyndet anger. Kanalens **Status**, under **Inställningar > Anpassade kanaler** i administratörspanelen, säger varför: statusen som dess tjänst svarade med, eller att tjänsten inte svarade i tid, avvisade anslutningen, har ett värdnamn som inte hittas, eller ett TLS-certifikat som OneUptime avvisar. Åtgärda tjänsten, och välj sedan **Skicka test** där: nästa jourlarm eller test som kommer fram tar bort fyndet. Se [När en kanal slutar leverera](/docs/self-hosted/custom-notification-channels#när-en-kanal-slutar-leverera).

För att se om OneUptime når tjänsten frågar du från OneUptimes egen server. Vilken HTTP-status som helst, även en felstatus, betyder att den gör det; annars säger felet varför inte:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime in-container fetch '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container fetch '<channel URL>'
```
:::

### Slack och Microsoft Teams

Inställningarna för Slack- och Microsoft Teams-apparna är serverns, så när en av dem slutar fungera slutar den fungera i alla projekt samtidigt. Varje fynd säger vad som är fel, med åtgärden, och länkar till appens guide: [Slack](/docs/self-hosted/slack-integration#när-oneuptime-hälsa-säger-att-slack-appen-inte-fungerar) eller [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#när-oneuptime-hälsa-säger-att-microsoft-teams-appen-inte-fungerar). Kopiera värdena igen från din Slack-apps sida på api.slack.com, eller från appregistreringen i Azure-portalen, och ange dem sedan:

:::tabs
@tab Docker Compose
```ini title="config.env"
SLACK_APP_CLIENT_ID=
SLACK_APP_CLIENT_SECRET=
SLACK_APP_SIGNING_SECRET=
MICROSOFT_TEAMS_APP_CLIENT_ID=
MICROSOFT_TEAMS_APP_CLIENT_SECRET=
MICROSOFT_TEAMS_APP_TENANT_ID=
```

Kör sedan `npm start`.
@tab Kubernetes
```yaml title="values.yaml"
slackApp:
  clientId:
  clientSecret:
  signingSecret:
microsoftTeamsApp:
  clientId:
  clientSecret:
  tenantId:
```

Kör sedan `helm upgrade`.
:::

### Aviseringar om avbrott når ingen

När den här serverns e-post slutar fungera kan OneUptime inte meddela huvudadministratörerna via e-post. Den meddelar dem via push, på varje enhet där de har loggat in i OneUptime-appen, eller via SMS, till numret som anges på kortet **Aviseringar om avbrott** under **OneUptime-hälsa** i administratörspanelen. Fyndet säger att inget av sätten skulle nå någon: ingen huvudadministratör har en enhet som push når, och inget nummer får SMS. Logga in i OneUptime-appen som huvudadministratör, eller ange ett nummer att skicka SMS till på det kortet, vilket går via serverns egna SMS-inställningar. Välj sedan **Skicka test** där: det säger vad varje sätt gjorde. Se [Få veta när e-post eller sonderna slutar fungera](/docs/emails/email-providers#få-veta-när-e-post-eller-sonderna-slutar-fungera).

:::tabs
@tab Docker Compose
`npm run doctor` säger det tills push eller SMS skulle nå en huvudadministratör:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` säger det tills push eller SMS skulle nå en huvudadministratör:

```bash
helm test my-oneuptime --logs
```
:::

### Jourlarm som misslyckas

Jourlarm kunde inte levereras under den senaste timmen, i alla projekt: fyndet säger hur många, och koderna som leverantörerna svarade med. **Leverans**, under **OneUptime-hälsa** i administratörspanelen, listar varje kod med vad den betyder, hur många projekt den påverkar, och om de jourlarmen gick via serverns inställningar eller ett projekts egna. Åtgärda inställningarna eller leverantörskontot som koden anger: serverns på deras sida under **Inställningar** i administratörspanelen, och ett projekts eget Twilio-konto, SMTP-server eller arbetsyteanslutning i det projektet. Varje meddelande, och vad leverantören svarade, finns i projektets [aviseringsloggar](/docs/notifications/notification-logs).

Fyndet försvinner en timme efter att felen upphör:

:::tabs
@tab Docker Compose
`npm run doctor` listar det till dess:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` listar det till dess:

```bash
helm test my-oneuptime --logs
```
:::

### Jourpolicyer som inte startar

Körningar av jourpolicyer kunde inte startas under den senaste timmen, så de larmade ingen: fyndet säger hur många. En körning startar inte när till exempel databasen får timeout eller dess policy togs bort ett ögonblick innan. Loggen namnger varje körnings policy, incidenten, larmet eller episoden som den gällde, och varför, på en rad med `could not be started`. Postens jourflik visar de körningar som startade: larma för hand alla andra som behövs. Fyndet försvinner en timme efter den senaste körningen som inte startade.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

Läs också `npm run logs -- worker` när `worker`-containrarna körs.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Läs också `kubectl logs deploy/my-oneuptime-worker` med `worker.enabled`.
:::

### Studsad e-post och spamklagomål

Serverns egen e-posttjänst rapporterade att för många av de e-postmeddelanden som servern skickade under de senaste 24 timmarna studsade permanent, eller markerades som spam: se [Läs studsar och spamklagomål](/docs/emails/email-providers#läs-studsar-och-spamklagomål). E-posttjänster granskar ett konto vars andel studsar når 5 % eller vars andel klagomål passerar 0,1 %, och Amazon SES kan pausa ett vid 10 % eller 0,5 %: då misslyckas varje e-postmeddelande som servern skickar. Båda andelarna finns på kortet **Studsar och spamklagomål**, under **Inställningar > Notifieringar > E-post** i administratörspanelen.

- Studsar: **Adresser som e-postservern avvisade**, på samma sida, listar varje adress som studsade, och varje projekts **E-postlogg** markerar de e-postmeddelanden som gjorde det. Ta bort de adresserna från statussidors prenumeranter och aviseringsmetoder.
- Spamklagomål: skicka e-post från statussidor bara till prenumeranter som har bett om det, och håll avregistreringen ett klick bort.

Andelarna räknar bara de händelser som servern tog emot. Ett POST-anrop som den avvisade, och en händelse som den inte kunde spara, finns i appens logg:

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## Sett från värden och klustret

OneUptime kontrollerar sig själv inifrån, så den kan inte se en egen container som startar om gång på gång, att serverns disk fylls eller en podd som aldrig startar. Den schemalagda doctor-körningen kontrollerar det utifrån och rapporterar vad den hittar till OneUptime-hälsa: under **Sett från värden** på Docker Compose och **Sett från klustret** på Kubernetes, var och en med tiden för sin senaste rapport. Ett fynd att åtgärda meddelas huvudadministratörerna en gång, så som OneUptimes egna fynd meddelas. En rapport innehåller varje fynds text och åtgärd, och aldrig en loggrad eller en inställning.

- På Docker Compose schemalägger `npm start` `npm run doctor -- --report` var 15:e minut, med en systemd-timer, eller en cron-rad där den inte kan använda systemd. `DOCTOR_SCHEDULE` i `config.env` anger hur ofta: `5m`, `10m`, `15m`, `30m` eller `1h`, eller `off`.
- På Kubernetes kör Helm-diagrammets doctor-CronJob `diagnose.sh` i OneUptimes namnrymd var 15:e minut. Dess roll läser OneUptimes poddar, händelser, Jobs, Deployments, volymanspråk och autoskalare där, och varken en hemlighet, en logg eller ett skal. `doctor.schedule.everyMinutes` i dina Helm-värden anger hur ofta, och `doctor.schedule.enabled: false` stänger av den.

### Sett från värden eller klustret

Varje fynd anger vad doctor hittade, och hur det åtgärdas. En kontroll som inte kunde köras står under dem, med orsaken och vad som behöver göras. När doctor inte kunde kontrollera något är det fyndet, med orsaken och vad den behöver. Kör doctor för att se vart och ett i sin helhet:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Åtgärda det den säger. Nästa rapport utelämnar det som är åtgärdat, och fyndet försvinner.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Åtgärda det den säger. CronJobbets nästa rapport utelämnar det som är åtgärdat, och fyndet försvinner.
:::

### Ingen rapport från den schemalagda doctor-körningen

OneUptime-hälsa säger det när ingen rapport har kommit på dubbelt så lång tid som schemat anger: det som bara värden eller klustret ser kontrolleras inte förrän en kommer.

:::tabs
@tab Docker Compose
Se om schemat körs, och varför en körning inte rapporterade:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Utan systemd visar `crontab -l` dess rad, eller `/etc/cron.d/oneuptime-doctor` som root. `npm start` lägger tillbaka schemat. För att stoppa det sätter du `DOCTOR_SCHEDULE=off` i `config.env` och kör `npm start`.
@tab Kubernetes
Se CronJobbets senaste körningar, och läs loggen för en av dem:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

Ett Job som misslyckades säger varför i sin logg. Medan OneUptime installeras eller uppgraderas avslutas en körning som inte finner den redo ännu utan fel, och nästa körning kontrollerar igen. Kubernetes tar bort ett misslyckat Job ett dygn efter att det avslutats.

För att stoppa det sätter du `doctor.schedule.enabled` till `false` i dina Helm-värden och kör `helm upgrade`. OneUptime-hälsa slutar vänta på dess rapporter 7 dagar efter den senaste.
:::

## Kontroller som inte kunde köras

OneUptime säger när den inte kunde läsa det den kontrollerar, i stället för att kalla det felfritt: klockorna i dess datalager, om den avvisar telemetri, eller om `ENCRYPTION_SECRET` är nyckeln som databasen krypterades med. Orsaken finns i appens logg, på en rad som nämner `AdminHealth`. Oftast svarade ett datalager inte: åtgärda det fyndet först. Välj sedan **Kontrollera igen**.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## Fynd med en egen guide

De här fynden länkar till guiden som täcker dem, för Docker Compose och Kubernetes:

| Fynd | Guide |
| --- | --- |
| Databasmigreringar som misslyckades eller fortfarande körs, och en uppgradering som stannade | [Kör migreringarna igen](/docs/installation/upgrading#kör-migreringarna-igen) |
| Bakgrundsjobb, köarbetare, schemalagda jobb och OneUptimes egna kontroller | [När ingen server arbetar med köerna](/docs/self-hosted/architecture#när-ingen-server-arbetar-med-köerna) |
| Bakgrundsjobb som fortsätter att misslyckas | [När bakgrundsjobb fortsätter att misslyckas](/docs/self-hosted/architecture#när-bakgrundsjobb-fortsätter-att-misslyckas) |
| Schemalagda jobb som inte körs, fortsätter att misslyckas eller hoppas över | [När ett schemalagt jobb stannar eller fortsätter att misslyckas](/docs/self-hosted/architecture#när-ett-schemalagt-jobb-stannar-eller-fortsätter-att-misslyckas) |
| Omstarter av processer, minne, händelseloop och saknade processer | [När en process startar om gång på gång](/docs/self-hosted/architecture#när-en-process-startar-om-gång-på-gång) |
| Blandade versioner, inställningar som skiljer sig mellan poddar, och en global sonds version | [När delar av OneUptime kör olika versioner eller inställningar](/docs/self-hosted/architecture#när-delar-av-oneuptime-kör-olika-versioner-eller-inställningar) |
| Globala Runners | [När en global Runner slutar skicka heartbeats](/docs/runbooks/agents#när-en-global-runner-slutar-skicka-heartbeats) |
| Avvisade ClickHouse-infogningar, skrivskyddade tabeller, Keeper och distribuerade infogningar | [När ClickHouse avvisar telemetri](/docs/self-hosted/clickhouse-disk#när-clickhouse-avvisar-telemetri) |
| Telemetri som passerat sin lagringstid | [Telemetri som passerat sin lagringstid](/docs/self-hosted/clickhouse-disk#telemetri-som-passerat-sin-lagringstid) |
| ClickHouse-disk som enligt prognosen blir full | [När den blir full](/docs/self-hosted/clickhouse-disk#när-den-blir-full) |
| Heartbeat | [Övervaka OneUptime utifrån](/docs/installation/docker-compose#övervaka-oneuptime-utifrån), på [Kubernetes](/docs/installation/kubernetes#övervaka-oneuptime-utifrån) |
| Tar inte emot, och förlorad telemetri | [När OneUptime inte tar emot data](/docs/monitor/when-oneuptime-is-not-receiving) |
| Globala sonder som ligger efter, och schemaläggning av sonder | [En sond ligger efter](/docs/probe/custom-probe#en-sond-ligger-efter) |
| Adress, och certifikatet som folk får där | [Slå på HTTPS](/docs/installation/self-hosting-guide#slå-på-https) |
| DNS och nätverk | [Andra utgående anslutningar](/docs/self-hosted/private-network-access#andra-utgående-anslutningar) |
| Krypteringshemlighet | [När ENCRYPTION_SECRET inte stämmer med databasen](/docs/self-hosted/secrets#när-encryption_secret-inte-stämmer-med-databasen), och [Rotera ENCRYPTION_SECRET](/docs/self-hosted/secrets#rotera-encryption_secret) för den som OneUptime levererades med |
| Registrering av globala sonder | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Klusternyckel | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Lösenord till datalager | [Lösenord till datalager](/docs/self-hosted/secrets#lösenord-till-datalager) |
| Inkommande e-post | [Konfigurera OneUptime](/docs/self-hosted/sendgrid-inbound-email#konfigurera-oneuptime) |
| Avvisade återanrop från Twilio | [Konfigurera nätverksåtkomst](/docs/self-hosted/twilio-integration#3-konfigurera-nätverksåtkomst) |
| Återanrop från Twilio som inte når den här servern | [Publicera återanrop från en privat installation](/docs/self-hosted/twilio-integration#publicera-återanrop-från-en-privat-installation) |
| Helm-chartet, på Kubernetes | [Vad diagrammet varnar för](/docs/installation/kubernetes#vad-diagrammet-varnar-för) |
| Skrivningar av telemetri | [Inställningar vars standardvärde har ändrats](/docs/installation/upgrading#inställningar-vars-standard-ändrades) |
| Version, en pågående uppgradering och en databas som en nyare version har migrerat | [Uppgradering](/docs/installation/upgrading), på den fristående snabbstarten [Uppdatera snabbstarten](/docs/installation/docker-compose#uppdatera-snabbstarten) |
| Versioner av datalager: äldre än OneUptime kan köras på, vid slutet av sin livslängd, eller nyare än OneUptime är testad på | [Versioner av datalager](/docs/installation/upgrading#datalagrens-versioner) |
