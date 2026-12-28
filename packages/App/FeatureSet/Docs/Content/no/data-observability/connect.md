# Koble til en database

Dataobserverbarhet leser hver database med en bruker som bare leser katalogen: hvilke tabeller og visninger den inneholder, kolonnene, radene og størrelsen deres, og når de ble endret. Denne siden viser det minste hver databasemotor trenger, hvordan du holder tilkoblingsstrengen inne i nettverket ditt med en sonde eller med Database Agent som du allerede kjører, og hvordan du senere endrer, fjerner eller sletter en database.

## Før du begynner

- **En rolle som kan koble til databaser**: Prosjekteier, Prosjektadministrator eller Telemetriadministrator.
- **En skrivebeskyttet bruker**, opprettet med setningene nedenfor. Sjekker du legger til senere, leser rader i tabellene de sjekker, så gi brukeren `SELECT` på de tabellene først når du legger til en sjekk.

## Velg hvem som kobler til

Under **Dataobserverbarhet > Databaser** velger du **Koble til en database**, og deretter:

- **OneUptime kobler til**: lim inn en tilkoblingsstreng. Den lagres kryptert, brukes bare av OneUptimes workers og vises aldri igjen.
- **En sonde i mitt nettverk kobler til**: velg en av sondene dine, og oppgi navnet på miljøvariabelen på sonden som inneholder tilkoblingsstrengen, for eksempel `ORDERS_DB_URL`. Tilkoblingsstrengen forlater aldri nettverket ditt. Se [Egendefinerte sonder](/docs/probe/custom-probe).
- **Min Database Agent kobler til**: velg databaseserveren som [Database Agent](/docs/telemetry/databases) allerede kjører ved siden av, og oppgi databasen på den som skal leses (eller la databasenavnet stå tomt på MySQL og MariaDB for å overvåke alle databaser brukeren kan lese). Agenten leser den med brukere fra sitt eget miljø, så ingen bruker lagres i OneUptime. Se [Gjennom en Database Agent](#gjennom-en-database-agent).

En database som allerede er koblet til for Datasikkerhet, overvåkes også, uten at du trenger å koble til noe, og det samme gjelder hvert BigQuery-datasett [skytilkoblingen](/docs/telemetry/cloud-accounts) din har funnet.

## Databaser du kan koble til

**Databaser du kan koble til**, under **Databaser**, lister det prosjektet ditt allerede kjenner til og ingen har koblet til: databaser sporene dine snakker med, databaser i skykontoene dine, og databaser Databaseovervåking overvåker. **Koble til** starter skjemaet ut fra det som er kjent om hver av dem, med en tilkoblingsstreng du fyller ut. **Skjul** hindrer at en kommer tilbake. Ingenting leses før du kobler den til.

## Gjennom en Database Agent

En Database Agent når allerede databaseserveren sin og sender målingene derfra. Den kan også lese serverens PostgreSQL-, MySQL- og MariaDB-databaser for Dataobserverbarhet når eieren slår det på: legg til `ONEUPTIME_DATA_OBSERVABILITY=true` i agentens `.env`, og kjør `docker compose up -d`. Inntil da vises agenten med **Dataobserverbarhet slått av**, og en database som er koblet til gjennom den, sier hva du skal gjøre.

OneUptime forteller agenten hvilken database den skal lese (eller alle tilgjengelige ikke-systemdatabaser på en MySQL- eller MariaDB-server når ingen database er oppgitt) og hvilke sjekker som skal kjøres, hver med sin type og tabellen og kolonnene den leser. Den sender aldri en setning eller en bruker. Agenten bygger hver setning selv, ut fra de samme faste formene som OneUptimes egne collectorer bruker, og kjører hver i en skrivebeskyttet transaksjon med en grense på 30 sekunder. Den kjører en sjekk bare når hver tabell og kolonne sjekken nevner, finnes i katalogen den nettopp har lest, binder hver verdi sjekken sammenligner med, og sender tilbake ett tall per sjekk, aldri en rad. Sjekker av typen **Egendefinert SQL** og **Rader som feiler** kjører bare der agentens eier setter `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true`; andre steder sier de fra om det, og alle andre sjekker kjører.

Agenten leser katalogen med `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME`, eller med collectorens bruker, og kjører sjekker med `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME`, eller med katalogens bruker: gi hver av dem bare det fanene nedenfor viser for den. Agentens README viser alle variablene.

## En skrivebeskyttet bruker, per databasemotor

:::tabs
@tab PostgreSQL
```sql
CREATE ROLE oneuptime_reader LOGIN PASSWORD '...';
GRANT CONNECT ON DATABASE orders TO oneuptime_reader;
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
```

Krever PostgreSQL 10 eller nyere. Tilkoblingsstrengen: `postgres://oneuptime_reader:...@orders-db.internal:5432/orders?sslmode=require`. OneUptime leser `pg_class`, `pg_stat_user_tables` og `pg_attribute`: en tabell er endret når tellerne for innsettinger, oppdateringer eller slettinger har flyttet seg, og lest når skanntellerne har gjort det.
@tab MySQL and MariaDB
```sql
CREATE USER 'oneuptime_reader'@'%' IDENTIFIED BY '...';
GRANT SHOW VIEW, REFERENCES ON orders.* TO 'oneuptime_reader'@'%';
GRANT SELECT ON performance_schema.table_io_waits_summary_by_table TO 'oneuptime_reader'@'%';
```

Krever MySQL 5.7 eller nyere, eller MariaDB 10.1 eller nyere. `performance_schema` lar OneUptime se skrivinger og lesinger mellom innsamlingene; uten den viser `information_schema.TABLES` likevel når hver tabell sist ble endret. Oppgi en database for å overvåke bare den, eller utelat den (og gi tilgang på `*.*` i stedet for `orders.*`) for å overvåke alle databaser brukeren kan lese, unntatt serverens egne.
@tab SQL Server
```sql
CREATE LOGIN oneuptime_reader WITH PASSWORD = '...';
CREATE USER oneuptime_reader FOR LOGIN oneuptime_reader;
GRANT VIEW DEFINITION TO oneuptime_reader;
GRANT VIEW DATABASE STATE TO oneuptime_reader;
```

`VIEW DATABASE STATE` lar OneUptime lese størrelser, siste oppdateringer og siste lesinger.
@tab Amazon Redshift
```sql
CREATE USER oneuptime_reader PASSWORD '...';
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
ALTER USER oneuptime_reader SYSLOG ACCESS UNRESTRICTED;
```

Koble til med en PostgreSQL-tilkoblingsstreng til endepunktet for klyngen eller arbeidsgruppen, for eksempel `postgres://oneuptime_reader:...@cluster.abc123.us-east-1.redshift.amazonaws.com:5439/dev?sslmode=require`. `SYSLOG ACCESS UNRESTRICTED` lar OneUptime lese antall rader og størrelser, alle brukeres siste skrivinger og lesinger, og avstamning fra spørringsloggen. Uten den viser endringer i antall rader i en tabell likevel når tabellen ble endret.
@tab Snowflake
```sql
CREATE ROLE ONEUPTIME_READER;
GRANT USAGE ON DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT USAGE ON ALL SCHEMAS IN DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT REFERENCES ON ALL TABLES IN DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT USAGE ON WAREHOUSE CHECKS_WH TO ROLE ONEUPTIME_READER;
GRANT IMPORTED PRIVILEGES ON DATABASE SNOWFLAKE TO ROLE ONEUPTIME_READER;
CREATE USER ONEUPTIME_READER DEFAULT_ROLE = ONEUPTIME_READER RSA_PUBLIC_KEY = 'MIIBIjANBgkqh...';
GRANT ROLE ONEUPTIME_READER TO USER ONEUPTIME_READER;
```

Snowflake leses gjennom SQL API-et med nøkkelparautentisering. Koble til med JSON:

```json
{ "account": "myorg-myaccount", "user": "ONEUPTIME_READER", "privateKey": "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----", "database": "ANALYTICS", "warehouse": "CHECKS_WH", "role": "ONEUPTIME_READER" }
```

Katalogen leses med `SHOW`, som ikke trenger noe warehouse, så innsamlingen koster ingen kreditter. Bare sjekker kjører på warehouset, etter tidsplanen du gir dem.
@tab Google BigQuery
Hvert datasett skytilkoblingen din har funnet, overvåkes med tjenestekontoen til den tilkoblingen. Gi den **BigQuery Metadata Viewer** og **BigQuery Job User** på prosjektet for å lese katalogen, **BigQuery Data Viewer** på tabellene sjekkene dine leser, og **BigQuery Resource Viewer** for avstamning fra jobbene.

Hver innsamling leser datasettets `__TABLES__` (rader, byte og siste endring, uten kostnad) og `INFORMATION_SCHEMA.COLUMNS` (fakturert etter BigQuerys minimum på 10 MB). For å koble til et datasett uten en skytilkobling oppgir du JSON med en nøkkel for en tjenestekonto:

```json
{ "projectId": "my-project", "dataset": "analytics", "location": "US", "serviceAccountJson": { "type": "service_account", "...": "..." } }
```
@tab ClickHouse
```sql
CREATE USER oneuptime_reader IDENTIFIED BY '...' SETTINGS readonly = 2;
GRANT SHOW TABLES, SHOW COLUMNS ON *.* TO oneuptime_reader;
GRANT SELECT ON system.parts TO oneuptime_reader;
GRANT SELECT ON system.part_log TO oneuptime_reader;
GRANT SELECT ON system.query_log TO oneuptime_reader;
```

ClickHouse leses gjennom HTTP-grensesnittet, port 8443 med TLS (ClickHouse Cloud) eller 8123 uten: `clickhouse://oneuptime_reader:...@abc123.us-east-1.aws.clickhouse.cloud:8443/analytics`. Oppgi en database for å overvåke bare den, eller utelat den for å overvåke alle databaser unntatt serverens egne. `system.parts` lar OneUptime se hver innsetting (en sammenslåing teller ikke), `system.part_log`, der serveren fører den, gir tidspunktet for hver innsetting, og `system.query_log` gir siste lesinger og avstamning én gang i timen. Hver setning kjører skrivebeskyttet, så selv en bruker som kunne ha skrevet, kan ikke gjøre det.
@tab Databricks
```sql
GRANT USE CATALOG, BROWSE ON CATALOG main TO `oneuptime-reader`;
GRANT USE SCHEMA ON CATALOG main TO `oneuptime-reader`;
GRANT USE CATALOG ON CATALOG system TO `oneuptime-reader`;
GRANT USE SCHEMA, SELECT ON SCHEMA system.access TO `oneuptime-reader`;
```

Én katalog i Unity Catalog er én database. Koble til med en service principal, eller med et personlig tilgangstoken som `"token"` i stedet for `clientId` og `clientSecret`:

```json
{ "host": "adb-1234567890123456.7.azuredatabricks.net", "clientId": "...", "clientSecret": "...", "catalog": "main", "warehouseId": "abc123def456" }
```

Katalogen, kolonnene og siste commit for hver Delta-tabell kommer fra REST API-et til Unity Catalog uten noe SQL warehouse, så innsamlingen koster ingen beregningskapasitet. Sjekker, samt avstamning og siste lesinger fra `system.access.table_lineage` én gang i timen, kjører på SQL warehouset du oppgir; gi service principalen **Can use** på det.
@tab Oracle
```sql
CREATE USER oneuptime_reader IDENTIFIED BY "...";
GRANT CREATE SESSION TO oneuptime_reader;
GRANT READ ON sales.orders TO oneuptime_reader;
GRANT SELECT_CATALOG_ROLE TO oneuptime_reader;
```

Krever Oracle Database 12.1 eller nyere. Oracle leses over sin egen protokoll uten en Oracle-klient å installere: `oracle://oneuptime_reader:...@orders-db.internal:1521/ORCLPDB1`. Brukeren ser tabellene den kan lese: gi `READ` på hver tabell som skal overvåkes, slik at den kan spørre mot dem og aldri låse eller endre dem. `SELECT_CATALOG_ROLE` lar OneUptime lese hver tabells størrelse, og `ALL_TAB_MODIFICATIONS` gir hver tabells inserts, updates og deletes siden siste statistikk, og når den sist endret seg.
@tab Amazon Athena
Én Glue-database er én database. Tabellene og visningene, kolonnene og statistikken deres og hver Iceberg-tabells siste commit kommer fra Glue Data Catalogs API, som ikke leser data og ikke koster noe. Sjekker kjøres som Athena-spørringer i workgroupen du oppgir. Koble til med nøklene til en IAM-bruker eller -rolle som kan kalle `glue:GetDatabase` og `glue:GetTables` og for sjekker kjøre Athena-spørringer i workgroupen med lesetilgang til tabellenes data:

```json
{ "region": "us-east-1", "accessKeyId": "AKIA...", "secretAccessKey": "...", "database": "analytics", "workgroup": "primary", "outputLocation": "s3://acme-athena-results/oneuptime/" }
```
@tab MongoDB
```javascript
use admin
db.createUser({
  user: "oneuptime_reader",
  pwd: "...",
  roles: [{ role: "readAnyDatabase", db: "admin" }]
})
```

Krever MongoDB 4.4 eller nyere. MongoDB leses med sin egen driver: `mongodb+srv://oneuptime_reader:...@cluster0.example.mongodb.net/` eller `mongodb://` med vertene til et replica set. En database i stien er den eneste som overvåkes; uten en overvåkes hver database brukeren kan lese, og `{ role: "read", db: "orders" }` i stedet for `readAnyDatabase` begrenser den til én. Dokumentene, størrelsen og skrivingene til hver samling kommer fra `$collStats`, og når den sist fikk et dokument, fra dens nyeste `_id`. Feltene kommer fra validatorens JSON-skjema, ellers fra navnene og typene til feltene i de 100 nyeste dokumentene, regnet ut i databasen slik at ingen verdi forlater den. Dokumenter leses på en sekundær der det finnes en, og en egendefinert kontroll er en aggregeringspipeline som JSON.
@tab Microsoft Dataverse
OneUptime logger på miljøet som en app. Registrer en i Microsoft Entra ID, og gi den en klienthemmelighet. Legg den deretter til i miljøet som programbruker: åpne miljøet i Power Platform admin center, og deretter **Settings** > **Users + permissions** > **Application users** > **New app user**. Gi den en sikkerhetsrolle som kan lese tabellene du overvåker.

Koble til med JSON:

```json
{ "environmentUrl": "https://contoso.crm.dynamics.com", "tenantId": "72f988bf-86f1-41af-91ab-2d7cd011db47", "clientId": "11111111-2222-3333-4444-555555555555", "clientSecret": "..." }
```

Eller med en Dataverse-tilkoblingsstreng, i den formen SDK-ene bruker: `AuthType=ClientSecret;Url=https://contoso.crm.dynamics.com;ClientId=...;ClientSecret=...`. Utelat leietakeren, så sier miljøet selv hvilken det ligger i.

Et miljø har hundrevis av egne tabeller, så bare disse overvåkes: de sentrale forretningstabellene (`account`, `contact`, `lead`, `opportunity`, `quote`, `salesorder`, `invoice`, `product`, `incident`, `email`, `phonecall`, `appointment`, `task` og `annotation`) og de egendefinerte tabellene dine. Tabellene til Microsofts apper, der navnene starter med `msdyn_`, `adx_` eller et annet `ms`-prefiks, utelates. Oppgi en hvilken som helst annen tabell med det logiske navnet for å overvåke den også: `"tables": ["msdyn_workorder", "systemuser"]`.

Hvert femte minutt gir Web API-et hver tabells definisjon, rader og nyeste `modifiedon`, som er når den sist ble endret. Radene kommer fra tellingen Dataverse gjør én gang om dagen, så de kan ligge opptil en dag etter. Kolonnene leses én gang i timen. Hver innsamling sender to forespørsler, og én til per overvåket tabell, som telles med i appens grense på 6000 forespørsler på fem minutter. En forespørsel som feiler et øyeblikk hos Dataverse, eller som Dataverse ber om å vente noen sekunder med, sendes på nytt, høyst to ganger; når Dataverse ber om å vente lenger, venter resten av lesingene til neste innsamling. Hvis Dataverse ikke kan lese en tabell, utelates bare den, med Dataverses egen feilkode og feilmelding, og den hoppes over til neste forsøk: en time senere, deretter to timer, så fire, opptil en dag. Databasens side viser tabellene som hoppes over, under **Tabeller som hoppes over**. **Samle inn nå** spør etter alle igjen med en gang, og det samme gjør en endring i miljøets tabeller eller i appen som leser dem. Utelat en tabell for å slutte å lese den.

Sjekker kjører som skrivebeskyttet SQL på miljøets TDS-endepunkt, på port 1433 eller 5558, pålogget som den samme appen. Det er på med mindre en administrator har slått det av. Der tilgangskontroll på brukernivå er slått på for det, trenger appens rolle rettigheten **Allow user to access TDS endpoint**. Endepunktets SQL har verken regulære uttrykk, `WITH` eller utvalg, så en sjekk der leser hver rad.
:::

## TLS til PostgreSQL, Redshift og MySQL

Tilkoblingsstrengen sier om OneUptime bruker TLS, og hva det kontrollerer. Overalt der en PostgreSQL- eller Redshift-streng ber om TLS, kontrollerer OneUptime sertifikatet og verten det nevner, så `sslmode=require` er like streng som `sslmode=verify-full`, i motsetning til i `psql`.

| PostgreSQL og Redshift | MySQL og MariaDB | Hva det gjør |
| --- | --- | --- |
| `sslmode=require`, `sslmode=verify-ca` eller `sslmode=verify-full` | `ssl-mode=VERIFY_IDENTITY` | Kobler til over TLS, og bare til en database med et sertifikat som er klarert og nevner verten i tilkoblingsstrengen. |
| | `ssl-mode=VERIFY_CA` med `ssl-ca` | Kobler til over TLS, og bare til en database med et sertifikat som utstederen i `ssl-ca` har signert, uansett hvilken vert det nevner. |
| `sslmode=no-verify` | `ssl-mode=REQUIRED` | Kobler til over TLS og godtar ethvert sertifikat. Noen mellom OneUptime og databasen kunne lese passordet og dataene, så bruk det bare på et nettverk du stoler på. |
| `sslmode=disable` | `ssl-mode=DISABLED` | Kobler til uten TLS. |
| Ingen av disse | Ingen av disse | Bruker TLS der databasen tilbyr det, med ethvert sertifikat, og kobler ellers til uten TLS. |

Et sertifikat er klarert når en offentlig sertifiseringsinstans har signert det. For et som din egen instans har signert, kobler du til gjennom en sonde og oppgir filen med instansens sertifikat, med stien på sonden: legg til `sslrootcert=/path/to/ca.pem` i en PostgreSQL- eller Redshift-streng, eller `ssl-ca=/path/to/ca.pem` i en MySQL-streng. Hvis du kjører OneUptime selv, kan du i stedet [stole på din egen sertifiseringsinstans](/docs/self-hosted/private-network-access#stol-på-din-egen-sertifiseringsinstans) for alle tilkoblinger på én gang.

## Hva som leses, og hvor ofte

| Hva | Når |
| --- | --- |
| Tabeller, visninger, kolonner, rader, størrelse og siste endring | Hvert femte minutt |
| Sjekker | Hvert 15. minutt, hver time, hver 6. time eller hver dag, slik hver sjekk angir |
| Avstamning og siste lesinger fra spørringshistorikken | Én gang i timen, tilbake til forrige lesing |

Hver setning kjører skrivebeskyttet, med tidsavbrudd for setninger og låser der databasemotoren har det. En forespørsel som et øyeblikk avvises eller feiler hos Snowflake, Databricks, BigQuery, Athena, ClickHouse eller Dataverse, med en 429, en 503 eller tjenestens eget svar om at den er for opptatt, sendes på nytt, høyst to ganger og innenfor ett minutts venting per innsamling, og aldri på en måte som kan kjøre en setning to ganger. Tilkoblingsstrengen logges aldri og fjernes fra hver feilmelding. En statistikk brukeren ikke har lov til å lese, utelates med en advarsel på databasen, og gir aldri en mislykket innsamling. Tilkoblinger til private adresser avvises på OneUptime Cloud: bruk en sonde.

## Administrer en database

Hver database har en side **Innstillinger**: velg **Innstillinger** på raden dens under **Databaser**, eller i menyen dens.

- **Rediger detaljer** gir den nytt navn. Datasikkerhet viser samme navn.
- **Endre tilkobling** gir den en ny bruker, en annen sonde eller en Database Agent. En lagret tilkoblingsstreng vises aldri igjen: la feltet stå tomt for å beholde den. Flytter du en database til en Database Agent, slettes den lagrede tilkoblingsstrengen, med mindre Datasikkerhet tar stikkprøver av databasens innhold med den.
- **Stopp overvåking**, på **Oversikt** for den, slutter å lese den en stund og beholder tabellene og historikken deres. **Overvåk igjen** starter igjen. Til den er lest igjen, viser tabellene **Ikke overvåket** i stedet for hvor ferske de er: ingen av dem kalles sen, og et dataprodukt bedømmes etter de andre tabellene sine.
- **Fjern fra Dataobserverbarhet** slutter å lese den og glemmer tabellene, sjekkene deres og historikken deres. Datasikkerhet beholder databasen, tilkoblingen og det skanningene fant, og den tilbys igjen under **Databaser du kan koble til**.
- **Slett database** sletter den fra OneUptime, sammen med det Dataobserverbarhet og Datasikkerhet har lagret om den. Bekreftelsen viser først hva som forsvinner.

En database her er også et datalager i Datasikkerhet. Så lenge Datasikkerhet er avhengig av den (den fant databasen, noen la den til der, eller den har funn, problemer, skanninger, eiere eller en oppføring i behandlingsprotokollen om den), kan bare noen som kan slette Datasikkerhets datalagre, slette den, og bare noen som kan redigere dem, kan endre tilkoblingen Datasikkerhet tar stikkprøver av innholdet med. Innstillinger sier fra om dette ved knappen det gjelder. Monitorer som overvåker en database, beholdes når den forsvinner: slett dem under **Monitorer**.

## Lesereplikaer

En lesereplika i PostgreSQL eller SQL Server flytter ikke skrivetellerne sine, så en tabell der kan se uendret ut mens den endres. OneUptime ser at det er en replika, utelater tellerne, sier fra om det på databasen, og faller tilbake på tabellens størrelse og rader. Koble til primærdatabasen der du kan, eller oppgi en [aktualitetskolonne](/docs/data-observability/table-health) for tabellene som betyr noe.

## Lagringsstier

Ikke alt du er avhengig av ligger i en database. Et eksport som havner i en bucket hver natt, er like forsinket, eller like kort, som en hvilken som helst tabell. Under **Lagringsstier** velger du **Rediger stier** for en bucket [skytilkoblingen](/docs/telemetry/cloud-accounts) din fant, på Amazon S3, Google Cloud Storage eller en Azure-lagringskonto, og oppgir stiene som betyr noe, én per linje. På Azure starter du hver med containerens navn.

Hver sti vises deretter under **Tabeller**: det nyeste objektet er når den sist ble endret, objektene er radene, og størrelsen deres er størrelsen, og de samme varslene gjelder. Bare navn, størrelser og tidspunkter leses, aldri et objekt. En sti med mer enn 10000 objekter har ikke noe eksakt antall, noen eksakt størrelse eller noe eksakt nyeste objekt, og sier fra om det: oppgi en smalere.

## Feilsøking

- **Databasen viser Database Agent ikke klar.** Agenten kan ikke lese den nå, og databasens side sier hvorfor: serveren har ingen Database Agent tilkoblet, eller agenten er slått av for Dataobserverbarhet (`ONEUPTIME_DATA_OBSERVABILITY=true` slår den på), har ikke latt høre fra seg, er for gammel (kjør dens `install.sh` på nytt), eller kjører på en server som verken er PostgreSQL eller MySQL.
- **Innsamlingen fra databasen mislykkes.** Meldingen sier hvorfor: en vert OneUptime ikke når, en pålogging som avvises, en TLS-modus serveren ikke godtar. En database inne i nettverket ditt kobler du til gjennom en sonde. For Snowflake, Databricks, BigQuery, Athena, ClickHouse og Dataverse nevner meldingen hva som ble lest, tjenestens egen feilkode og feilmelding, og forespørsels- eller spørrings-ID-en som tjenestens brukerstøtte kan spore, når tjenesten oppgir en. **Samle inn nå** prøver igjen med en gang, og siden viser hvordan det gikk.
- **Tabeller viser ingen siste endring.** Brukeren kan ikke lese databasemotorens statistikk: gi det fanen for databasemotoren din viser, eller vent til antall rader i en tabell har endret seg to ganger.
- **En tabell mangler.** Den ligger i et skjema brukeren ikke kan bruke, eller den er utelatt på databasen. Gi `USAGE` på skjemaet, eller fjern utelatelsen.
- **En MySQL-tabell har ingen kolonner.** Brukeren trenger `REFERENCES`, som ovenfor: det viser kolonnene i en tabell uten å gi noen lesing av radene.
- **Et Dataverse-miljø sier at det avviste appen.** Legg appen til i miljøet som programbruker, med en sikkerhetsrolle som kan lese tabellene, som på fanen Microsoft Dataverse.
- **En Dataverse-tabell hoppes over.** Dataverse kunne ikke lese den, og **Tabeller som hoppes over** på databasens side sier hvorfor, med Dataverses egne ord. Hvis appens sikkerhetsrolle ikke har lov til å lese tabellen, gir du rollen lesetilgang og velger deretter **Samle inn nå**: den spør etter alle tabellene som hoppes over, igjen med en gang.
- **En Dataverse-tabell mangler.** Bare de sentrale forretningstabellene og de egendefinerte tabellene dine overvåkes. Oppgi den i `tables`, med det logiske navnet.

## Neste steg

:::cards
- [Tabellhelse](/docs/data-observability/table-health): Hva hver innsamling lærer om hver tabell, og varslene den anbefaler.
- [Kontroller og avstemminger](/docs/data-observability/checks): Regler for hva en tabell inneholder.
:::
