# Flytta OneUptime

Flytta en självhostad OneUptime, med dess användare, monitorer, incidenter, lagrade inloggningsuppgifter och sonder, till en ny Docker Compose-server, från Docker Compose till Kubernetes, till ett nytt Kubernetes-kluster, eller från den medföljande PostgreSQL till en som din molnleverantör kör. Kommandona är de i OneUptime 18.4, dess skript och dess Helm-diagram.

:::cards
- [Innan du flyttar](#innan-du-flyttar): Ordningen som varje flytt följer, och varför.
- [Från Docker Compose till Docker Compose](#från-docker-compose-till-docker-compose): Samma installation på en ny server.
- [Från Docker Compose till Kubernetes](#från-docker-compose-till-kubernetes): Från `config.env` till Helm-diagrammet.
- [Från Kubernetes till Kubernetes](#från-kubernetes-till-kubernetes): En release på ett nytt kluster.
- [Till en hanterad PostgreSQL](#till-en-hanterad-postgresql): Amazon RDS, Cloud SQL eller Azure Database for PostgreSQL i stället för den medföljande.
- [Inställningar och diagramvärden](#inställningar-och-diagramvärden): Vilket av diagrammets värden varje inställning i `config.env` blir.
:::

## Innan du flyttar

Varje flytt tar samma steg, i den här ordningen:

1. **Nycklarna först.** Ge den nya installationen den gamla installationens `ENCRYPTION_SECRET` och dess andra nycklar innan den startar för första gången. OneUptime krypterar de inloggningsuppgifter det lagrar med `ENCRYPTION_SECRET`, och startar inte på en databas som krypterats med en annan nyckel. PostgreSQL tar sitt lösenord bara när det skapar sin databas, och en sond behåller sina monitorer bara med sin egen nyckel.
2. **Samma version på båda.** Uppdatera den gamla installationen först, och installera sedan den versionen på den nya. En säkerhetskopia kan även återställas på en nyare version, men en flytt och en uppgradering på en gång ger två möjliga orsaker till ett och samma problem.
3. **Säkerhetskopiera med OneUptime stoppat.** Stoppa OneUptime, låt dess databaser fortsätta köra och säkerhetskopiera dem: inget skrivs efter säkerhetskopian.
4. **Återställ till en tom databas.** OneUptime har aldrig startat på den nya installationens databas.
5. **Flytta ClickHouse, eller börja utan din telemetri.** ClickHouse innehåller dina loggar, spårningar och mätvärden. Dess egna kommandon `BACKUP` och `RESTORE` flyttar dem. Hoppa över båda, så startar den nya installationen utan dem.
6. **Starta och kontrollera.** OneUptime startar bara när `ENCRYPTION_SECRET` är nyckeln som dess data krypterades med. Logga in, hitta dina monitorer och öppna **OneUptime-hälsa** i administratörspanelen: den listar inget att åtgärda.
7. **Byt DNS och peka dina sonder mot den nya installationen.** Håll den gamla stoppad: två installationer med samma data larmar båda ditt team.

Där en Valkey körs, som på Kubernetes, innehåller den cacheminnen, räknare, lås och de godkännanden i arbetsflöden som ingen har svarat på än, och inget i det flyttas: se till att de godkännandena besvaras först. Utan en, som på Docker Compose, finns godkännandena i PostgreSQL och flyttas med den. Behåll den gamla installationen, dess volymer och dess säkerhetskopior tills den nya har körts som du förväntar dig i några dagar.

I Enterprise Edition kan säkerhetskopiorna som administratörspanelen gör återställas på den nya installationen, med Docker Compose eller med Kubernetes, så de flyttar också en installation från Docker Compose till Helm-diagrammet: se [Flytta till en ny server](/docs/installation/backups#flytta-till-en-ny-server). Dess första steg är den här sidans första steg: nycklarna.

## Från Docker Compose till Docker Compose

Kör varje kommando i mappen `oneuptime` på den server som steget nämner.

:::steps
### Kopiera config.env till den nya servern

Klona release-grenen på den nya servern, som [Installera OneUptime](/docs/installation/docker-compose#installera-oneuptime) gör, och kopiera den gamla serverns `config.env` till den nya mappen. Ange din gamla servers adress och mapp i stället för `you@old-server:oneuptime`:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

Kör inte `npm start` än: den första starten skapar databaserna, med lösenorden i `config.env`. Behåll `HOST` som det är: det används av länkar i e-postmeddelanden, statussidor, sonder och agenter. En nyckel som OneUptime läser från en fil (se [Läs hemligheter från filer](/docs/self-hosted/hardening#läs-hemligheter-från-filer)) finns inte i `config.env`: kopiera även den filen och din `docker-compose.override.yml`, till samma sökvägar.

### Uppdatera den gamla servern

Uppdatera den gamla servern till den senaste versionen, som [Uppdatera OneUptime](/docs/installation/docker-compose#uppdatera-oneuptime) beskriver, så att båda kör samma version:

```bash
git checkout release
npm run update
```

Kontrollera sedan att versionen som den gamla servern kör är den som den nya mappen innehåller:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

Kör den första raden var som helst, med din adress, och den andra i den nya serverns mapp `oneuptime`.

### Stoppa den gamla servern och säkerhetskopiera den

Stoppa OneUptime på den gamla servern, starta bara PostgreSQL och ClickHouse, och säkerhetskopiera dem:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` skriver PostgreSQL:s säkerhetskopia till `Backups/db-<date>T<time>Z-v<version>.backup` och låter ClickHouse skriva sin egen, `move`, till sin volym. Den sista raden kopierar den till mappen `move-clickhouse`. ClickHouses säkerhetskopia behöver plats för dess data två gånger: i volymen och i `move-clickhouse`. För att inte ta med din telemetri kör du bara `npm run backup` och hoppar över [Återställ ClickHouse på den nya servern](#återställ-clickhouse-på-den-nya-servern).

Stoppa sedan även den gamla serverns databaser:

```bash
npm stop
```

### Kopiera säkerhetskopiorna till den nya servern

Från den gamla servern:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### Starta den nya serverns databaser

Starta bara PostgreSQL och ClickHouse på den nya servern. PostgreSQL skapar sin databas med lösenordet i `config.env`, och databasen är tom:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### Återställ ClickHouse på den nya servern

Kopiera ClickHouses säkerhetskopia till dess volym, gör ClickHouse till dess ägare och återställ den:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Den sista raden skriver ut återställningens id och `RESTORED`. `oneuptime` är `CLICKHOUSE_DATABASE` i `config.env`: sätt in ditt eget värde i dess ställe om du har ändrat det. ClickHouse kommer före PostgreSQL eftersom OneUptime startar när PostgreSQL har återställts, med `npm start` nedan.

### Återställ PostgreSQL på den nya servern

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` kontrollerar att `ENCRYPTION_SECRET` är nyckeln som säkerhetskopian krypterades med, och avbryter om den inte är det. Den återställer säkerhetskopian till en ny databas, uppdaterar den till den här versionen och sätter den i den tomma databasens ställe. `--no-safety-backup` hoppar över en säkerhetskopia av den tomma databasen. OneUptime kördes inte, så återställningen lämnar starten åt `npm start`, som slutar med **OneUptime is up!** Se [Säkerhetskopiera och återställ](/docs/installation/docker-compose#säkerhetskopiera-och-återställ) för vad återställningen gör i varje steg.

### Kontrollera den nya servern

OneUptime startade, så `ENCRYPTION_SECRET` är nyckeln som dina data krypterades med: OneUptime startar inte på en databas som krypterats med en annan. Logga in med ett konto från den gamla servern och hitta dina projekt, monitorer och incidenter. I administratörspanelen listar **OneUptime-hälsa** inget att åtgärda. Ta sedan bort kopiorna av ClickHouses säkerhetskopia, på båda servrarna:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

På den gamla servern ligger `move` i volymen `clickhouse`, som förblir som den är tills du tar bort volymen.

### Peka DNS mot den nya servern

Peka DNS-posten för `HOST` mot den nya servern. Dess sond och dess Runner körs med de gamla nycklarna, så de är den gamla serverns, med monitorer och allt. Sonder, agenter och insamlare som du kör på andra ställen ansluter till `HOST` och följer DNS-posten. Håll den gamla servern stoppad, med sina volymer, tills den nya har körts som du förväntar dig i några dagar.
:::

## Från Docker Compose till Kubernetes

`npm run export-helm-values` gör om `config.env` till Helm-diagrammets värden, och data flyttas som säkerhetskopior. Ange de här först, på datorn där du kör `helm` och `kubectl`:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Exportera config.env till Helm-värden

På Docker Compose-servern, i mappen `oneuptime`:

```bash
npm run export-helm-values
```

Det skriver `oneuptime-values.yaml`: diagrammets värden för varje inställning som `config.env` ändrade från `config.example.env`, och alltid för adressen, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, sondens och Runnerns nycklar och databasernas lösenord. En inställning som OneUptime läser och som diagrammet inte har något eget värde för hamnar i `extraEnv`. Det skriver ut värdet som varje inställning blev, och nämner varje inställning som det inte förde över, med skälet: läs den listan. Filen innehåller dina nycklar, så förvara den lika säkert som `config.env`. Kopiera den till datorn där du kör `helm`.

En inställning som fortfarande har ett standardvärde som en äldre `config.example.env` levererade, till exempel `VAPID_SUBJECT=mailto:support@oneuptime.com`, har du inte valt själv. Om `npm run update` ändrar det standardvärdet på egen hand, lämnar exporten inställningen åt diagrammets standardvärde. Om `npm run update` låter dig bestämma, för exporten över den. I båda fallen nämner exporten inställningen och säger varför. En inställning som `ONEUPTIME_KEEP_OLD_DEFAULTS` nämner förs över som din.

En egen PostgreSQL, ClickHouse eller Valkey, som `DATABASE_HOST`, `CLICKHOUSE_HOST` eller `VALKEY_HOST` pekar ut, hamnar i `externalPostgres`, `externalClickhouse` eller `externalValkey`, och diagrammets egen stängs av. Dina data finns redan där: hoppa över dess säkerhetskopiering och dess återställning nedan.

### Installera diagrammet i samma version

Ta reda på vilken version Docker Compose-servern kör och installera sedan diagrammet i den versionen, med OneUptimes egna poddar avstängda tills vidare: `deployment.disableDeployments` startar bara PostgreSQL, ClickHouse och Valkey.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Lägg till `-f values.yaml` med det som klustret behöver och Docker Compose inte gjorde, till exempel dess ingress: se [Installera diagrammet](/docs/installation/kubernetes#installera-diagrammet). Vänta tills `kubectl get pods -n $NAMESPACE` visar poddarna för PostgreSQL, ClickHouse och Valkey som `Running`.

### Stoppa Docker Compose och säkerhetskopiera

Stoppa OneUptime på Docker Compose-servern, starta bara PostgreSQL och ClickHouse, och säkerhetskopiera dem:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

Kopiera `Backups/db-<date>T<time>Z-v<version>.backup` och mappen `move-clickhouse` till datorn där du kör `kubectl`. För att inte ta med din telemetri kör du bara `npm run backup` och hoppar över [Återställ ClickHouse på Kubernetes](#återställ-clickhouse-på-kubernetes).

### Återställ PostgreSQL på Kubernetes

Kopiera säkerhetskopian till PostgreSQL-podden och kontrollera att databasen är tom:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

Det skriver ut `0`: OneUptime har inte startat på den. Återställ säkerhetskopian till den, med flaggorna som `npm run restore` använder, och ta sedan bort kopian:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` är diagrammets databas, `postgresql.auth.database`, som ett eget `DATABASE_NAME` exporterades till. De här stegen gäller diagrammets egen PostgreSQL. För CloudNativePG flyttar du först till den, och följer sedan [Migrera till CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md).

### Återställ ClickHouse på Kubernetes

Kopiera ClickHouses säkerhetskopia till dess podd, gör ClickHouse till dess ägare, återställ den och ta sedan bort kopian:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

Återställningen skriver ut sitt id och `RESTORED`. De här stegen gäller diagrammets egen ClickHouse, som har sina data på poddens volym: den behöver plats för säkerhetskopian bredvid dessa data.

### Starta OneUptime på Kubernetes

Uppgradera releasen utan `deployment.disableDeployments`, med samma version och värdefiler:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

Migreringsjobbet körs först, utan något att göra på data från den här versionen, och sedan startar OneUptimes poddar. När `kubectl get pods -n $NAMESPACE` visar varje podd som `Running` och redo, frågar `helm test $RELEASE -n $NAMESPACE --logs` OneUptime vad som är fel med det. Logga in med ett konto från Docker Compose-servern, hitta dina monitorer och öppna **OneUptime-hälsa** i administratörspanelen.

### Peka DNS mot klustret

Peka DNS-posten för `HOST` mot klustrets ingress. Diagrammets sond, `probes.one`, har `GLOBAL_PROBE_1_KEY` som nyckel: den är Docker Compose-serverns `probe-1`, med monitorer och allt. Håll Docker Compose-servern stoppad, med sina volymer, tills klustret har körts som du förväntar dig i några dagar.
:::

## Från Kubernetes till Kubernetes

Kör varje kommando med `kubectl` och `helm` på det kluster som steget nämner: `kubectl config use-context` byter för båda. Ange de här först:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Kopiera värdena och nycklarna

Spara releasens värden på det gamla klustret och skriv ut nycklarna och lösenorden som diagrammet skapade:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

Lägg in varje utskriven nyckel i `values.yaml`, under dess namn i diagrammet:

| Skrivs ut som | Ange den som |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

Nycklar som du har i egna Secret-objekt, som värdena `existingSecret` eller `externalSecrets` pekar ut, stannar där: skapa även de Secret-objekten på det nya klustret. `values.yaml` innehåller nu dina nycklar: förvara den lika säkert som dem.

### Installera samma version på det nya klustret

`helm list -n $NAMESPACE` på det gamla klustret visar diagrammet som releasen kör, till exempel `oneuptime-18.4.0`. Installera den versionen på det nya klustret, med OneUptimes egna poddar avstängda tills vidare:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### Stoppa det gamla klustret och säkerhetskopiera det

Stoppa OneUptimes poddar på det gamla klustret, och låt dess databaser fortsätta köra:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Dumpa PostgreSQL i dess podd, kopiera ut dumpen och kontrollera att kopian är likadan:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

Låt sedan ClickHouse säkerhetskopiera sig självt och kopiera ut säkerhetskopian:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`BACKUP` skriver ut sitt id och `BACKUP_CREATED`. Hoppa över det för att inte ta med din telemetri.

### Återställ på det nya klustret

Återställ PostgreSQL och ClickHouse på det nya klustret med kommandona i [Återställ PostgreSQL på Kubernetes](#återställ-postgresql-på-kubernetes) och [Återställ ClickHouse på Kubernetes](#återställ-clickhouse-på-kubernetes), med `DUMP=oneuptime-move.dump`.

### Starta OneUptime på det nya klustret

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

Kontrollera det som i [Starta OneUptime på Kubernetes](#starta-oneuptime-på-kubernetes).

### Peka DNS mot det nya klustret

Peka DNS-posten för `HOST` mot det nya klustrets ingress. Sonderna har sina gamla nycklar, så de är det gamla klustrets, med monitorer och allt. Håll den gamla releasen stoppad, med sina volymer, tills det nya klustret har körts som du förväntar dig i några dagar.
:::

## Till en hanterad PostgreSQL

Flytta OneUptimes PostgreSQL till en som din molnleverantör kör, till exempel Amazon RDS, Google Cloud SQL eller Azure Database for PostgreSQL. OneUptime, ClickHouse och nycklarna stannar där de är.

:::steps
### Skapa databasen

Skapa en användare för OneUptime på den hanterade PostgreSQL, och en databas som användaren äger. Användaren får också skapa databaser: `npm run restore` återställer till en ny databas och byter sedan namn på den.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

Med Docker Compose använder du den huvudversion som din installation kör, `POSTGRES_VERSION` i `config.env` (17 på en ny installation, 15 när den inte är angiven): `npm run backup` dumpar med den versionens `pg_dump`, som inte kan dumpa en nyare server.

### Stoppa OneUptime och säkerhetskopiera PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
Stoppa OneUptimes poddar och dumpa PostgreSQL i dess podd, som [Stoppa det gamla klustret och säkerhetskopiera det](#stoppa-det-gamla-klustret-och-säkerhetskopiera-det) gör, utan att kopiera ut dumpen. `VERSION` är diagramversionen som releasen kör, som `helm list -n $NAMESPACE` visar.
:::

### Peka OneUptime mot den hanterade PostgreSQL

:::tabs
@tab Docker Compose
Ange de här i `config.env`, med din databas adress. Inställningarna `DATABASE_BACKUP_*` håller den nattliga säkerhetskopieringen på den, och inställningarna `DATABASE_RESTORE_*` anger var nästa steg återställer till:

```ini title="config.env"
DATABASE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_PORT=5432
DATABASE_USERNAME=oneuptime
DATABASE_PASSWORD=<password>
DATABASE_NAME=oneuptimedb
DATABASE_BACKUP_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_BACKUP_PORT=5432
DATABASE_BACKUP_USERNAME=oneuptime
DATABASE_BACKUP_NAME=oneuptimedb
DATABASE_RESTORE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_RESTORE_PORT=5432
DATABASE_RESTORE_USERNAME=oneuptime
DATABASE_RESTORE_NAME=oneuptimedb
```

När din leverantör kräver TLS anger du `DATABASE_SSL_ENABLED=true` och `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, så att OneUptime kontrollerar databasens certifikat. Lägg CA:n som signerade det i `DATABASE_SSL_CA`, om inte en offentlig CA gjorde det, som hos Azure Database for PostgreSQL: Amazon RDS och Google Cloud SQL har en egen ([den CA varje leverantör behöver](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Ange `DATABASE_SSL_CERT` och `DATABASE_SSL_KEY` bara när den begär ett klientcertifikat.
@tab Kubernetes
Stäng av diagrammets PostgreSQL och ange din egen, i den `values.yaml` som releasen körs med:

```yaml title="values.yaml"
postgresql:
  enabled: false
externalPostgres:
  host: oneuptime.abc123.eu-west-1.rds.amazonaws.com
  port: 5432
  username: oneuptime
  password: <password>
  database: oneuptimedb
```

När din leverantör kräver TLS anger du `externalPostgres.ssl.enabled: true` och `externalPostgres.ssl.verify: true`, så att OneUptime kontrollerar databasens certifikat, med CA:n som signerade det i `externalPostgres.ssl.ca`, om inte en offentlig CA gjorde det ([den CA varje leverantör behöver](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Ange `externalPostgres.ssl.cert` och `externalPostgres.ssl.key` bara när den begär ett klientcertifikat.
:::

### Återställ till den hanterade PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
Återställningen tar den senaste säkerhetskopian, den du just gjorde, till en ny databas på den hanterade PostgreSQL, och sätter den i den tomma databasens ställe. `npm start` startar sedan OneUptime på den.
@tab Kubernetes
Återställ dumpen från PostgreSQL-podden till den hanterade PostgreSQL, som podden måste nå:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

Starta sedan OneUptime med de nya värdena:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### Kontrollera OneUptime på den hanterade PostgreSQL

Logga in, hitta dina monitorer och öppna **OneUptime-hälsa** i administratörspanelen. Data i den medföljande PostgreSQL stannar där de var: med Docker Compose i volymen `postgres`, som containern `postgres` fortsätter att köra på, och med Kubernetes i `PersistentVolumeClaim` för `$RELEASE-postgresql`. Ta bort dem när OneUptime har körts på den hanterade som du förväntar dig i några dagar.
:::

## Inställningar och diagramvärden

`npm run export-helm-values` ger diagrammet ett värde för varje inställning i `config.env` som har ett, och nämner de andra. De som en flytt behöver mest:

| `config.env` | Diagrammets värde |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, eller `externalPostgres.password` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, eller `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, eller `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| `APP_TAG` för Enterprise Edition, eller `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| En inställning som OneUptime läser och som diagrammet saknar värde för, till exempel `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

När `DATABASE_HOST`, `CLICKHOUSE_HOST` eller `VALKEY_HOST` pekar ut en egen server stängs diagrammets egen av: `postgresql.enabled`, `clickhouse.enabled` eller `valkey.enabled` är `false`. Diagrammets version väljer avbildningarna, så versionen i `APP_TAG` är den `--version` som du installerar.

## Felsökning

:::details RESTORE säger att en tabell redan innehåller data
OneUptime startade på den nya ClickHouse före återställningen och skrev till den. Stoppa OneUptime igen, låt databaserna fortsätta köra, ta sedan bort den nya installationens ClickHouse-databas, som ännu inte innehåller något av ditt, och återställ igen. Med Docker Compose:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Med Kubernetes skickar du samma rad till `clickhouse-client` i ClickHouse-podden, som återställningen gör.
:::

:::details RESTORE säger Permission denied
Kopian av säkerhetskopian tillhör användaren som kopierade den, och ClickHouse kan inte läsa den. Kör återställningens `chown`-rad igen, och sedan återställningen.
:::

:::details Säkerhetskopieringen säger att File-säkerhetskopian redan finns
Ett tidigare försök lämnade sin säkerhetskopia i ClickHouses volym. Ta bort den och säkerhetskopiera sedan igen. Med Docker Compose:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

Med Kubernetes kör du `rm -rf /var/lib/clickhouse/backups/move` i ClickHouse-podden.
:::

:::details pg_restore avbryts eftersom något redan finns
OneUptime startade på diagrammets databas före återställningen och skapade sina tabeller. På den nya installationen, där databasen ännu inte innehåller något av ditt, tar du bort den, skapar den igen och återställer igen:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime startar inte: ENCRYPTION_SECRET är inte nyckeln
Den nya installationen har en annan `ENCRYPTION_SECRET` än den som dina data krypterades med. Ange den gamla, som [När ENCRYPTION_SECRET inte stämmer med databasen](/docs/self-hosted/secrets#när-encryption_secret-inte-stämmer-med-databasen) beskriver, och starta OneUptime igen.
:::

## Nästa steg

:::cards
- [Säkerhetskopior](/docs/installation/backups): Enterprise Editions schemalagda säkerhetskopior, som också flyttar en installation.
- [Kubernetes och Helm](/docs/installation/kubernetes): Kör OneUptime på ditt eget kluster.
- [Hemligheter](/docs/self-hosted/secrets): Varje nyckel som en installation har, och vad som slutar fungera när den ändras.
:::
