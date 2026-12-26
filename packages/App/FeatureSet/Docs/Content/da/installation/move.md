# Flyt OneUptime

Flyt en selvhostet OneUptime, med dens brugere, monitorer, hændelser, gemte loginoplysninger og sonder, til en ny Docker Compose-server, fra Docker Compose til Kubernetes, til en ny Kubernetes-klynge eller fra den medfølgende PostgreSQL til en, din cloududbyder kører. Kommandoerne er dem fra OneUptime 18.4, dens scripts og dens Helm-chart.

:::cards
- [Før du flytter](#før-du-flytter): Den rækkefølge, hver flytning følger, og hvorfor.
- [Docker Compose til Docker Compose](#docker-compose-til-docker-compose): Den samme installation på en ny server.
- [Docker Compose til Kubernetes](#docker-compose-til-kubernetes): Fra `config.env` til Helm-chartet.
- [Kubernetes til Kubernetes](#kubernetes-til-kubernetes): En release på en ny klynge.
- [Til en administreret PostgreSQL](#til-en-administreret-postgresql): Amazon RDS, Cloud SQL eller Azure Database for PostgreSQL i stedet for den medfølgende.
- [Indstillinger og chartværdier](#indstillinger-og-chartværdier): Hvilken af chartets værdier hver indstilling i `config.env` bliver til.
:::

## Før du flytter

Hver flytning tager de samme trin i denne rækkefølge:

1. **Nøglerne først.** Giv den nye installation den gamles `ENCRYPTION_SECRET` og dens andre nøgler, før den starter første gang. OneUptime krypterer de loginoplysninger, den gemmer, med `ENCRYPTION_SECRET` og starter ikke på en database, der er krypteret med en anden nøgle. PostgreSQL tager kun sin adgangskode, når den opretter sin database, og en sonde beholder kun sine monitorer med sin egen nøgle.
2. **Samme version på begge.** Opdatér den gamle installation først, og installér derefter den version på den nye. En backup kan også gendannes på en nyere version, men en flytning og en opgradering på én gang giver to mulige årsager til ét problem.
3. **Tag backup med OneUptime stoppet.** Stop OneUptime, lad dens databaser køre, og tag backup af dem: intet skrives efter backuppen.
4. **Gendan i en tom database.** OneUptime er aldrig startet på den nye installations database.
5. **Flyt ClickHouse, eller start uden din telemetri.** ClickHouse indeholder dine protokoller, spor og metrikker. Dens egne `BACKUP` og `RESTORE` flytter dem. Springer du begge over, starter den nye installation uden nogen.
6. **Start, og tjek.** OneUptime starter kun, når `ENCRYPTION_SECRET` er den nøgle, dens data blev krypteret med. Log ind, find dine monitorer, og åbn **OneUptime-tilstand** i Admin-dashboardet: den viser intet, der skal rettes.
7. **Skift DNS, og peg dine sonder mod den nye installation.** Hold den gamle stoppet: to installationer med de samme data tilkalder begge dit team.

Hvor en Valkey kører, som på Kubernetes, indeholder den cacher, tællere, låse og de godkendelser i arbejdsgange, som ingen har svaret på endnu, og intet i den flyttes: få de godkendelser besvaret først. Uden en, som på Docker Compose, er godkendelserne i PostgreSQL og flytter med den. Behold den gamle installation, dens volumes og dens backups, indtil den nye har kørt, som du forventer, i nogle dage.

På Enterprise Edition kan de backups, Admin-dashboardet tager, gendannes på den nye installation, på Docker Compose eller på Kubernetes, så de flytter også en installation fra Docker Compose til Helm-chartet: se [Flyt til en ny server](/docs/installation/backups#flyt-til-en-ny-server). Dens første trin er denne sides første trin: nøglerne.

## Docker Compose til Docker Compose

Kør hver kommando i mappen `oneuptime` på den server, trinnet nævner.

:::steps
### Kopiér config.env til den nye server

Klon release-grenen på den nye server, som [Installér OneUptime](/docs/installation/docker-compose#installér-oneuptime) gør, og kopiér den gamle servers `config.env` til den nye mappe. Sæt din gamle servers adresse og mappe i stedet for `you@old-server:oneuptime`:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

Kør ikke `npm start` endnu: den første start opretter databaserne med adgangskoderne i `config.env`. Behold `HOST`, som den er: links i e-mails, statussider, sonder og agenter bruger den alle. En nøgle, OneUptime læser fra en fil (se [Læs hemmeligheder fra filer](/docs/self-hosted/hardening#læs-hemmeligheder-fra-filer)), er ikke i `config.env`: kopiér også den fil og din `docker-compose.override.yml` til de samme stier.

### Opdatér den gamle server

Opdatér den gamle server til den seneste udgivelse, som [Opdatér OneUptime](/docs/installation/docker-compose#opdatér-oneuptime) siger, så begge kører samme version:

```bash
git checkout release
npm run update
```

Tjek derefter, at den version, den gamle server kører, er den, den nye mappe indeholder:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

Kør den første linje hvor som helst, med din adresse, og den anden i den nye servers mappe `oneuptime`.

### Stop den gamle server, og tag backup af den

Stop OneUptime på den gamle server, start PostgreSQL og ClickHouse alene, og tag backup af dem:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` skriver PostgreSQL's backup til `Backups/db-<date>T<time>Z-v<version>.backup` og får ClickHouse til at skrive sin egen, `move`, i sit volume. Den sidste linje kopierer den til mappen `move-clickhouse`. ClickHouses backup kræver plads til dens data to gange: i dens volume og i `move-clickhouse`. For at efterlade din telemetri skal du køre `npm run backup` alene og springe [Gendan ClickHouse på den nye server](#gendan-clickhouse-på-den-nye-server) over.

Stop derefter også den gamle servers databaser:

```bash
npm stop
```

### Kopiér backupperne til den nye server

Fra den gamle server:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### Start den nye servers databaser

Start PostgreSQL og ClickHouse alene på den nye server. PostgreSQL opretter sin database med adgangskoden i `config.env`, og databasen er tom:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### Gendan ClickHouse på den nye server

Kopiér ClickHouses backup ind i dens volume, gør den til ClickHouses, og gendan den:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Den sidste linje udskriver gendannelsens id og `RESTORED`. `oneuptime` er `CLICKHOUSE_DATABASE` i `config.env`: sæt din egen ind i stedet, hvis du har ændret den. ClickHouse kommer før PostgreSQL, fordi OneUptime starter, så snart PostgreSQL er gendannet, med `npm start` nedenfor.

### Gendan PostgreSQL på den nye server

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` tjekker, at `ENCRYPTION_SECRET` er den nøgle, backuppen blev krypteret med, og stopper, hvis den ikke er. Den gendanner backuppen i en ny database, bringer den op til denne version og sætter den i stedet for den tomme. `--no-safety-backup` udelader en backup af den tomme database. OneUptime kørte ikke, så gendannelsen overlader det til `npm start` at starte den, og den slutter med **OneUptime is up!** Se [Backup og gendannelse](/docs/installation/docker-compose#backup-og-gendannelse) for, hvad gendannelsen gør i hvert trin.

### Tjek den nye server

OneUptime startede, så `ENCRYPTION_SECRET` er den nøgle, dine data blev krypteret med: OneUptime starter ikke på en database, der er krypteret med en anden. Log ind med en konto fra den gamle server, og find dine projekter, monitorer og hændelser. I Admin-dashboardet viser **OneUptime-tilstand** intet, der skal rettes. Slet derefter kopierne af ClickHouses backup på begge servere:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

På den gamle server ligger `move` i volumet `clickhouse`, som forbliver, som det er, indtil du sletter volumet.

### Peg DNS mod den nye server

Peg DNS-posten for `HOST` mod den nye server. Dens sonde og dens Runner kører med de gamle nøgler, så de er den gamle servers, med monitorer og det hele. Sonder, agenter og collectors, du kører andre steder, forbinder til `HOST` og følger DNS-posten. Hold den gamle server stoppet, med dens volumes, indtil den nye har kørt, som du forventer, i nogle dage.
:::

## Docker Compose til Kubernetes

`npm run export-helm-values` gør `config.env` til Helm-chartets værdier, og dataene flyttes som backups. Sæt disse først på den computer, du kører `helm` og `kubectl` på:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Eksportér config.env til Helm-værdier

På Docker Compose-serveren, i mappen `oneuptime`:

```bash
npm run export-helm-values
```

Den skriver `oneuptime-values.yaml`: chartets værdier for hver indstilling, `config.env` har ændret i forhold til `config.example.env`, og altid for adressen, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, sondens og Runnerens nøgler og databaseadgangskoderne. En indstilling, OneUptime læser, som chartet ikke har sin egen værdi for, kommer i `extraEnv`. Den skriver den værdi ud, hver indstilling blev til, og nævner hver indstilling, den ikke tog med, med årsagen: læs den liste. Filen indeholder dine nøgler, så pas lige så godt på den som på `config.env`. Kopiér den til den computer, du kører `helm` på.

En indstilling, der stadig står på en standardværdi, som en ældre `config.example.env` leverede, såsom `VAPID_SUBJECT=mailto:support@oneuptime.com`, er ikke en, du har valgt. Hvis `npm run update` selv ændrer den standardværdi, overlader eksporten indstillingen til chartets standardværdi. Hvis `npm run update` lader dig bestemme, tager eksporten den med. Under alle omstændigheder nævner eksporten indstillingen og siger hvorfor. En indstilling, som `ONEUPTIME_KEEP_OLD_DEFAULTS` nævner, tages med som din.

En PostgreSQL, ClickHouse eller Valkey, du selv kører, nævnt af `DATABASE_HOST`, `CLICKHOUSE_HOST` eller `VALKEY_HOST`, kommer i `externalPostgres`, `externalClickhouse` eller `externalValkey`, og chartets egen slås fra. Dine data er der allerede: spring dens backup og dens gendannelse nedenfor over.

### Installér chartet i samme version

Find den version, Docker Compose-serveren kører, og installér derefter chartet i den version, med OneUptimes egne pods slået fra indtil videre: `deployment.disableDeployments` starter PostgreSQL, ClickHouse og Valkey alene.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Tilføj `-f values.yaml` med det, klyngen har brug for, som Docker Compose ikke havde, f.eks. dens ingress: se [Installér chartet](/docs/installation/kubernetes#installér-chartet). Vent, til `kubectl get pods -n $NAMESPACE` viser PostgreSQL-, ClickHouse- og Valkey-pods som `Running`.

### Stop Docker Compose, og tag backup af den

Stop OneUptime på Docker Compose-serveren, start PostgreSQL og ClickHouse alene, og tag backup af dem:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

Kopiér `Backups/db-<date>T<time>Z-v<version>.backup` og mappen `move-clickhouse` til den computer, du kører `kubectl` på. For at efterlade din telemetri skal du køre `npm run backup` alene og springe [Gendan ClickHouse på Kubernetes](#gendan-clickhouse-på-kubernetes) over.

### Gendan PostgreSQL på Kubernetes

Kopiér backuppen ind i PostgreSQL-poden, og tjek, at databasen er tom:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

Den skriver `0` ud: OneUptime er ikke startet på den. Gendan backuppen i den med de flag, `npm run restore` bruger, og slet derefter kopien:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` er chartets database, `postgresql.auth.database`, som et `DATABASE_NAME`, du selv har valgt, blev eksporteret til. Disse trin er til chartets egen PostgreSQL. For CloudNativePG skal du først flytte over på chartets egen PostgreSQL og derefter følge [Migrering til CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md).

### Gendan ClickHouse på Kubernetes

Kopiér ClickHouses backup ind i dens pod, gør den til ClickHouses, gendan den, og slet derefter kopien:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

Gendannelsen skriver sit id og `RESTORED` ud. Disse trin er til chartets egen ClickHouse, som gemmer sine data på podens volume: den skal have plads til backuppen ved siden af dataene.

### Start OneUptime på Kubernetes

Opgrader releasen uden `deployment.disableDeployments`, med den samme version og de samme værdifiler:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

Migrerings-Jobbet kører først, uden noget at gøre på data i denne version, og derefter starter OneUptimes pods. Når `kubectl get pods -n $NAMESPACE` viser hver pod som `Running` og klar, spørger `helm test $RELEASE -n $NAMESPACE --logs` OneUptime, hvad der er galt med den. Log ind med en konto fra Docker Compose-serveren, find dine monitorer, og åbn **OneUptime-tilstand** i Admin-dashboardet.

### Peg DNS mod klyngen

Peg DNS-posten for `HOST` mod klyngens ingress. Chartets sonde, `probes.one`, har `GLOBAL_PROBE_1_KEY` som sin nøgle: den er Docker Compose-serverens `probe-1`, med monitorer og det hele. Hold Docker Compose-serveren stoppet, med dens volumes, indtil klyngen har kørt, som du forventer, i nogle dage.
:::

## Kubernetes til Kubernetes

Kør hver kommando med `kubectl` og `helm` på den klynge, trinnet nævner: `kubectl config use-context` skifter begge. Sæt disse først:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Kopiér værdierne og nøglerne

Gem releasens værdier på den gamle klynge, og skriv de nøgler og adgangskoder ud, som chartet lavede:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

Sæt hver nøgle, den skriver ud, i `values.yaml` under dens navn i chartet:

| Skrevet ud som | Sæt den som |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

Nøgler, du opbevarer i dine egne Secrets, nævnt af værdierne `existingSecret` eller `externalSecrets`, bliver der: opret også de Secrets på den nye klynge. `values.yaml` indeholder nu dine nøgler: pas lige så godt på den som på dem.

### Installér den samme version på den nye klynge

`helm list -n $NAMESPACE` på den gamle klynge viser det chart, releasen kører, f.eks. `oneuptime-18.4.0`. Installér den version på den nye klynge med OneUptimes egne pods slået fra indtil videre:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### Stop den gamle klynge, og tag backup af den

Stop OneUptimes pods på den gamle klynge, og lad dens databaser køre:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Dump PostgreSQL i dens pod, kopiér dumpet ud, og tjek, at kopien er den samme:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

Få derefter ClickHouse til at tage backup af sig selv, og kopiér den ud:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`BACKUP` skriver sit id og `BACKUP_CREATED` ud. For at efterlade din telemetri skal du springe den over.

### Gendan på den nye klynge

Gendan PostgreSQL og ClickHouse på den nye klynge med kommandoerne fra [Gendan PostgreSQL på Kubernetes](#gendan-postgresql-på-kubernetes) og [Gendan ClickHouse på Kubernetes](#gendan-clickhouse-på-kubernetes), med `DUMP=oneuptime-move.dump`.

### Start OneUptime på den nye klynge

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

Tjek den som i [Start OneUptime på Kubernetes](#start-oneuptime-på-kubernetes).

### Peg DNS mod den nye klynge

Peg DNS-posten for `HOST` mod den nye klynges ingress. Sonderne har deres gamle nøgler, så de er den gamle klynges, med monitorer og det hele. Hold den gamle release stoppet, med dens volumes, indtil den nye klynge har kørt, som du forventer, i nogle dage.
:::

## Til en administreret PostgreSQL

Flyt OneUptimes PostgreSQL til en, din cloududbyder kører, f.eks. Amazon RDS, Google Cloud SQL eller Azure Database for PostgreSQL. OneUptime, ClickHouse og nøglerne bliver, hvor de er.

:::steps
### Opret databasen

Opret en bruger til OneUptime på den administrerede PostgreSQL og en database, som brugeren ejer. Brugeren skal også kunne oprette databaser: `npm run restore` gendanner i en ny database og omdøber den derefter.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

På Docker Compose skal du bruge den hovedversion, din installation kører, `POSTGRES_VERSION` i `config.env` (17 på en ny installation, 15, når den ikke er sat): `npm run backup` dumper med den versions `pg_dump`, som ikke kan dumpe en nyere server.

### Stop OneUptime, og tag backup af PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
Stop OneUptimes pods, og dump PostgreSQL i dens pod, som [Stop den gamle klynge, og tag backup af den](#stop-den-gamle-klynge-og-tag-backup-af-den) gør, uden at kopiere dumpet ud. `VERSION` er den chartversion, releasen kører, som `helm list -n $NAMESPACE` viser.
:::

### Peg OneUptime mod den administrerede PostgreSQL

:::tabs
@tab Docker Compose
Sæt disse i `config.env` med din databases adresse. Indstillingerne `DATABASE_BACKUP_*` holder den natlige backup på den, og indstillingerne `DATABASE_RESTORE_*` er der, hvor næste trin gendanner til:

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

Når din udbyder kræver TLS, så sæt `DATABASE_SSL_ENABLED=true` og `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, så OneUptime tjekker databasens certifikat. Læg den CA, der har udstedt det, i `DATABASE_SSL_CA`, medmindre en offentlig CA har, som hos Azure Database for PostgreSQL: Amazon RDS og Google Cloud SQL har deres egen ([den CA, hver udbyder kræver](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Sæt kun `DATABASE_SSL_CERT` og `DATABASE_SSL_KEY`, når den beder om et klientcertifikat.
@tab Kubernetes
Slå chartets PostgreSQL fra, og nævn din egen, i den `values.yaml`, releasen kører med:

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

Når din udbyder kræver TLS, så sæt `externalPostgres.ssl.enabled: true` og `externalPostgres.ssl.verify: true`, så OneUptime tjekker databasens certifikat, med den CA, der har udstedt det, i `externalPostgres.ssl.ca`, medmindre en offentlig CA har ([den CA, hver udbyder kræver](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Sæt kun `externalPostgres.ssl.cert` og `externalPostgres.ssl.key`, når den beder om et klientcertifikat.
:::

### Gendan i den administrerede PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
Gendannelsen tager den nyeste backup, den, du lige har taget, ind i en ny database på den administrerede PostgreSQL og sætter den i stedet for den tomme. `npm start` starter derefter OneUptime på den.
@tab Kubernetes
Gendan dumpet fra PostgreSQL-poden i den administrerede PostgreSQL, som poden skal kunne nå:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

Start derefter OneUptime med de nye værdier:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### Tjek OneUptime på den administrerede PostgreSQL

Log ind, find dine monitorer, og åbn **OneUptime-tilstand** i Admin-dashboardet. Den medfølgende PostgreSQL's data bliver, hvor de var: på Docker Compose i volumet `postgres`, som containeren `postgres` bliver ved med at køre på, og på Kubernetes i `PersistentVolumeClaim` for `$RELEASE-postgresql`. Slet dem, når OneUptime har kørt på den administrerede, som du forventer, i nogle dage.
:::

## Indstillinger og chartværdier

`npm run export-helm-values` giver chartet en værdi for hver indstilling i `config.env`, der har en, og nævner de andre. Dem, en flytning har mest brug for:

| `config.env` | Chartets værdi |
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
| `APP_TAG` for Enterprise Edition, eller `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| En indstilling, OneUptime læser, som chartet ingen værdi har for, f.eks. `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

Når `DATABASE_HOST`, `CLICKHOUSE_HOST` eller `VALKEY_HOST` nævner en server, du selv kører, slås chartets egen fra: `postgresql.enabled`, `clickhouse.enabled` eller `valkey.enabled` er `false`. Chartets version vælger imagene, så versionen i `APP_TAG` er den `--version`, du installerer.

## Fejlfinding

:::details RESTORE siger, at en tabel allerede indeholder data
OneUptime startede på den nye ClickHouse før gendannelsen og skrev til den. Stop OneUptime igen, lad databaserne køre, slet derefter den nye installations ClickHouse-database, som endnu ikke indeholder noget af dit, og gendan igen. På Docker Compose:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

På Kubernetes sender du den samme linje til `clickhouse-client` i ClickHouse-poden, som gendannelsen gør.
:::

:::details RESTORE siger Permission denied
Kopien af backuppen tilhører den bruger, der kopierede den, og ClickHouse kan ikke læse den. Kør gendannelsens `chown`-linje igen og derefter gendannelsen.
:::

:::details Backuppen siger, at File-backuppen allerede findes
Et tidligere forsøg efterlod sin backup i ClickHouses volume. Slet den, og tag derefter backup igen. På Docker Compose:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

På Kubernetes kører du `rm -rf /var/lib/clickhouse/backups/move` i ClickHouse-poden.
:::

:::details pg_restore stopper, fordi noget allerede findes
OneUptime startede på chartets database før gendannelsen og oprettede sine tabeller. Slet databasen på den nye installation, hvor den endnu ikke indeholder noget af dit, opret den igen, og gendan igen:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime starter ikke: ENCRYPTION_SECRET er ikke nøglen
Den nye installation har en anden `ENCRYPTION_SECRET` end den, dine data blev krypteret med. Sæt den gamle, som [Når ENCRYPTION_SECRET ikke matcher databasen](/docs/self-hosted/secrets#når-encryption_secret-ikke-matcher-databasen) siger, og start OneUptime igen.
:::

## Næste trin

:::cards
- [Sikkerhedskopier](/docs/installation/backups): Enterprise Editions planlagte backups, som også flytter en installation.
- [Kubernetes og Helm](/docs/installation/kubernetes): Kør OneUptime på din egen klynge.
- [Hemmeligheder](/docs/self-hosted/secrets): Hver nøgle, en installation har, og hvad det ødelægger at ændre den.
:::
