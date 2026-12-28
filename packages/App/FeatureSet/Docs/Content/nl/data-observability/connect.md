# Een database koppelen

Data-observability leest elke database met een login die alleen de catalogus ervan leest: welke tabellen en views erin staan, hun kolommen, rijen en grootte, en wanneer ze zijn gewijzigd. Deze pagina geeft wat elke engine minimaal nodig heeft, hoe je de verbindingsreeks binnen je netwerk houdt met een sonde of met de Database Agent die je al draait, en hoe je een database later wijzigt, uit Data Observability haalt of verwijdert.

## Voordat je begint

- **Een rol die databases kan koppelen**: Projecteigenaar, Projectbeheerder of Telemetriebeheerder.
- **Een alleen-lezen login**, aangemaakt met de statements hieronder. Controles die je later toevoegt, lezen rijen van de tabellen die ze controleren, dus geef de login pas `SELECT` op die tabellen wanneer je er een toevoegt.

## Kies wie verbinding maakt

Kies op **Data Observability > Databases** de knop **Een database koppelen**, en dan:

- **OneUptime maakt verbinding**: plak een verbindingsreeks. Die wordt versleuteld opgeslagen, alleen door de workers van OneUptime gebruikt en nooit meer getoond.
- **Een sonde in mijn netwerk maakt verbinding**: kies een van je sondes en geef de naam op van de omgevingsvariabele op de sonde die de verbindingsreeks bevat, zoals `ORDERS_DB_URL`. De verbindingsreeks verlaat je netwerk nooit. Zie [Aangepaste sondes](/docs/probe/custom-probe).
- **Mijn Database Agent maakt verbinding**: kies de databaseserver waarnaast zijn [Database Agent](/docs/telemetry/databases) al draait, en geef de database daarop op die gelezen moet worden (of laat de databasenaam leeg bij MySQL en MariaDB om elke database te volgen die zijn login kan lezen). De agent leest hem met logins uit zijn eigen omgeving, dus er wordt geen login in OneUptime opgeslagen. Zie [Via een Database Agent](#via-een-database-agent).

Een database die al voor Gegevensbeveiliging is gekoppeld, wordt ook bewaakt, zonder dat je iets hoeft te koppelen, net als elke BigQuery-dataset die je [cloudkoppeling](/docs/telemetry/cloud-accounts) heeft gevonden.

## Databases die je kunt koppelen

**Databases die u kunt koppelen**, onder **Databases**, toont wat je project al kent en niemand heeft gekoppeld: databases waarmee je traces praten, databases in je cloudaccounts en databases die Database Monitoring bewaakt. **Koppelen** start het formulier vanuit wat van elk bekend is, met een verbindingsreeks om in te vullen. **Verbergen** voorkomt dat er een terugkomt. Er wordt niets gelezen totdat je hem koppelt.

## Via een Database Agent

Een Database Agent bereikt zijn databaseserver al en stuurt de metrics ervan. Hij kan de PostgreSQL-, MySQL- en MariaDB-databases van die server ook voor Data Observability lezen, zodra de eigenaar dat inschakelt: voeg `ONEUPTIME_DATA_OBSERVABILITY=true` toe aan de `.env` van de agent en voer `docker compose up -d` uit. Tot die tijd staat de agent in de lijst met **Data Observability uit**, en een database die via hem is gekoppeld, zegt wat je moet doen.

OneUptime vertelt de agent welke database hij moet lezen (of elke toegankelijke niet-systeemdatabase op een MySQL- of MariaDB-server wanneer er geen database is opgegeven) en welke controles aan de beurt zijn, elk met zijn type en de tabel en kolommen die hij leest. Het stuurt nooit een statement of een login. De agent bouwt elk statement zelf, uit dezelfde vaste vormen die de eigen collectors van OneUptime gebruiken, en voert elk uit in een alleen-lezen transactie met een limiet van 30 seconden. Hij voert een controle alleen uit wanneer elke tabel en kolom die ze noemt in de catalogus staat die hij net heeft gelezen, bindt elke waarde waarmee de controle vergelijkt, en stuurt per controle één getal terug, nooit een rij. Controles van het type **Aangepaste SQL** en **Mislukte rijen** draaien alleen waar de eigenaar van de agent `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true` instelt; elders melden ze dat, en draait elke andere controle.

De agent leest de catalogus met `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME`, of met de login van de collector, en voert controles uit met `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME`, of met de login van de catalogus: geef elk alleen wat de tabbladen hieronder ervoor opsommen. De README van de agent somt elke variabele op.

## Een alleen-lezen login per engine

:::tabs
@tab PostgreSQL
```sql
CREATE ROLE oneuptime_reader LOGIN PASSWORD '...';
GRANT CONNECT ON DATABASE orders TO oneuptime_reader;
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
```

Vereist PostgreSQL 10 of nieuwer. De verbindingsreeks: `postgres://oneuptime_reader:...@orders-db.internal:5432/orders?sslmode=require`. OneUptime leest `pg_class`, `pg_stat_user_tables` en `pg_attribute`: een tabel is gewijzigd wanneer haar insert-, update- of delete-tellers bewogen, en gelezen wanneer haar scantellers dat deden.
@tab MySQL and MariaDB
```sql
CREATE USER 'oneuptime_reader'@'%' IDENTIFIED BY '...';
GRANT SHOW VIEW, REFERENCES ON orders.* TO 'oneuptime_reader'@'%';
GRANT SELECT ON performance_schema.table_io_waits_summary_by_table TO 'oneuptime_reader'@'%';
```

Vereist MySQL 5.7 of nieuwer, of MariaDB 10.1 of nieuwer. Met `performance_schema` ziet OneUptime schrijf- en leesacties tussen twee verzamelrondes; zonder dat zegt `information_schema.TABLES` nog steeds wanneer elke tabel voor het laatst is gewijzigd. Geef een database op om alleen die te volgen, of laat hem weg (en geef rechten op `*.*` in plaats van `orders.*`) om elke database te volgen die de login kan lezen, behalve die van de server zelf.
@tab SQL Server
```sql
CREATE LOGIN oneuptime_reader WITH PASSWORD = '...';
CREATE USER oneuptime_reader FOR LOGIN oneuptime_reader;
GRANT VIEW DEFINITION TO oneuptime_reader;
GRANT VIEW DATABASE STATE TO oneuptime_reader;
```

Met `VIEW DATABASE STATE` leest OneUptime groottes, laatste updates en laatste leesacties.
@tab Amazon Redshift
```sql
CREATE USER oneuptime_reader PASSWORD '...';
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
ALTER USER oneuptime_reader SYSLOG ACCESS UNRESTRICTED;
```

Maak verbinding met een PostgreSQL-verbindingsreeks naar het endpoint van het cluster of de workgroup, zoals `postgres://oneuptime_reader:...@cluster.abc123.us-east-1.redshift.amazonaws.com:5439/dev?sslmode=require`. Met `SYSLOG ACCESS UNRESTRICTED` leest OneUptime aantallen rijen en groottes, de laatste schrijf- en leesacties van elke gebruiker, en herkomst uit het querylog. Zonder dat zegt een wijziging in de rijen van een tabel nog steeds wanneer ze is gewijzigd.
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

Snowflake wordt gelezen via de SQL API, met sleutelpaarauthenticatie. Maak verbinding met JSON:

```json
{ "account": "myorg-myaccount", "user": "ONEUPTIME_READER", "privateKey": "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----", "database": "ANALYTICS", "warehouse": "CHECKS_WH", "role": "ONEUPTIME_READER" }
```

De catalogus wordt gelezen met `SHOW`, waarvoor geen warehouse nodig is, dus het verzamelen kost geen credits. Alleen controles draaien op het warehouse, volgens de planning die je ze geeft.
@tab Google BigQuery
Elke dataset die je cloudkoppeling heeft gevonden, wordt bewaakt met het serviceaccount van die koppeling. Geef het **BigQuery Metadata Viewer** en **BigQuery Job User** op het project om de catalogus te lezen, **BigQuery Data Viewer** op de tabellen die je controles lezen, en **BigQuery Resource Viewer** voor herkomst uit de jobs.

Elke verzamelronde leest de `__TABLES__` van de dataset (rijen, bytes en laatste wijziging, kosteloos) en de `INFORMATION_SCHEMA.COLUMNS` ervan (gefactureerd tegen het minimum van 10 MB van BigQuery). Om een dataset zonder cloudkoppeling te koppelen, geef je JSON op met een serviceaccountsleutel:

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

ClickHouse wordt gelezen via de HTTP-interface, poort 8443 met TLS (ClickHouse Cloud) of 8123 zonder: `clickhouse://oneuptime_reader:...@abc123.us-east-1.aws.clickhouse.cloud:8443/analytics`. Noem een database om alleen die te bewaken, of laat hem weg om elke database te bewaken behalve die van de server zelf. Met `system.parts` ziet OneUptime elke insert (een merge telt niet), `system.part_log` geeft, waar de server die bijhoudt, het tijdstip van elke insert, en `system.query_log` geeft eens per uur de laatste leesacties en de herkomst. Elk statement draait alleen-lezen, dus zelfs een login die zou kunnen schrijven, kan dat niet.
@tab Databricks
```sql
GRANT USE CATALOG, BROWSE ON CATALOG main TO `oneuptime-reader`;
GRANT USE SCHEMA ON CATALOG main TO `oneuptime-reader`;
GRANT USE CATALOG ON CATALOG system TO `oneuptime-reader`;
GRANT USE SCHEMA, SELECT ON SCHEMA system.access TO `oneuptime-reader`;
```

Eén catalogus van Unity Catalog is één database. Maak verbinding met een service principal, of met een persoonlijk toegangstoken als `"token"` in plaats van `clientId` en `clientSecret`:

```json
{ "host": "adb-1234567890123456.7.azuredatabricks.net", "clientId": "...", "clientSecret": "...", "catalog": "main", "warehouseId": "abc123def456" }
```

De catalogus, de kolommen ervan en de laatste commit van elke Delta-tabel komen uit de REST API van Unity Catalog, zonder SQL-warehouse, dus het verzamelen kost geen rekenkracht. Controles, en herkomst en laatste leesacties uit `system.access.table_lineage` eens per uur, draaien op het SQL-warehouse dat je opgeeft; geef de service principal daarop **Can use**.
@tab Oracle
```sql
CREATE USER oneuptime_reader IDENTIFIED BY "...";
GRANT CREATE SESSION TO oneuptime_reader;
GRANT READ ON sales.orders TO oneuptime_reader;
GRANT SELECT_CATALOG_ROLE TO oneuptime_reader;
```

Vereist Oracle Database 12.1 of nieuwer. Oracle wordt gelezen via het eigen protocol, zonder een Oracle-client te installeren: `oracle://oneuptime_reader:...@orders-db.internal:1521/ORCLPDB1`. De login ziet de tabellen die hij mag lezen: geef `READ` op elke tabel die bewaakt moet worden, zodat hij ze kan opvragen maar nooit vergrendelen of wijzigen. `SELECT_CATALOG_ROLE` laat OneUptime de grootte van elke tabel lezen, en `ALL_TAB_MODIFICATIONS` geeft de inserts, updates en deletes van elke tabel sinds de laatste statistieken, en wanneer hij voor het laatst wijzigde.
@tab Amazon Athena
Eén Glue-database is één database. De tabellen en views, hun kolommen en statistieken en de laatste commit van elke Iceberg-tabel komen uit de API van de Glue Data Catalog, die geen gegevens leest en niets kost. Controles draaien als Athena-query's in de workgroup die je opgeeft. Maak verbinding met de sleutels van een IAM-gebruiker of -rol die `glue:GetDatabase` en `glue:GetTables` mag aanroepen en voor controles Athena-query's in de workgroup mag uitvoeren met leestoegang tot de gegevens van de tabellen:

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

Vereist MongoDB 4.4 of nieuwer. MongoDB wordt gelezen met de eigen driver: `mongodb+srv://oneuptime_reader:...@cluster0.example.mongodb.net/`, of `mongodb://` met de hosts van een replica set. Een database in het pad is de enige die bewaakt wordt; zonder pad wordt elke database bewaakt die de login mag lezen, en `{ role: "read", db: "orders" }` in plaats van `readAnyDatabase` beperkt hem tot één. De documenten, grootte en schrijfacties van elke collectie komen uit `$collStats`, en wanneer er voor het laatst een document bij kwam uit de nieuwste `_id`. De velden komen uit het JSON-schema van de validator, of anders uit de namen en typen van de velden van de 100 nieuwste documenten, in de database bepaald zodat geen waarde haar verlaat. Documenten worden gelezen op een secondary als die er is, en een aangepaste controle is een aggregatiepijplijn, als JSON.
@tab Microsoft Dataverse
OneUptime meldt zich als app aan bij de omgeving. Registreer er een in Microsoft Entra ID en geef die een clientgeheim. Voeg de app daarna als toepassingsgebruiker toe aan de omgeving: open in het Power Platform admin center de omgeving en daarna **Settings** > **Users + permissions** > **Application users** > **New app user**. Geef hem een beveiligingsrol die de bewaakte tabellen mag lezen.

Maak verbinding met JSON:

```json
{ "environmentUrl": "https://contoso.crm.dynamics.com", "tenantId": "72f988bf-86f1-41af-91ab-2d7cd011db47", "clientId": "11111111-2222-3333-4444-555555555555", "clientSecret": "..." }
```

Of met een Dataverse-verbindingsreeks, in de vorm die de SDK's gebruiken: `AuthType=ClientSecret;Url=https://contoso.crm.dynamics.com;ClientId=...;ClientSecret=...`. Laat je de tenant weg, dan zegt de omgeving zelf in welke ze zit.

Een omgeving bevat honderden eigen tabellen, dus alleen deze worden bewaakt: de belangrijkste bedrijfstabellen (`account`, `contact`, `lead`, `opportunity`, `quote`, `salesorder`, `invoice`, `product`, `incident`, `email`, `phonecall`, `appointment`, `task` en `annotation`) en je eigen aangepaste tabellen. De tabellen van de apps van Microsoft, waarvan de namen beginnen met `msdyn_`, `adx_` of een ander `ms`-voorvoegsel, worden weggelaten. Noem elke andere tabel bij haar logische naam om die ook te bewaken: `"tables": ["msdyn_workorder", "systemuser"]`.

Elke vijf minuten geeft de Web API van elke tabel de definitie, de rijen en de nieuwste `modifiedon`, het moment waarop ze voor het laatst is gewijzigd. De rijen komen uit de telling die Dataverse eens per dag maakt, dus ze kunnen tot een dag achterlopen. De kolommen worden eens per uur gelezen. Elke verzamelronde doet twee verzoeken, plus één per bewaakte tabel, die meetellen voor de limiet van de app van 6.000 verzoeken in vijf minuten. Een verzoek dat bij Dataverse even mislukt, of waarvoor Dataverse vraagt een paar seconden te wachten, wordt opnieuw verstuurd, hoogstens twee keer; vraagt Dataverse langer te wachten, dan wachten de overige leesacties op de volgende verzamelronde. Een tabel die Dataverse niet kan lezen, wordt als enige weggelaten, met de eigen foutcode en foutmelding van Dataverse, en overgeslagen tot haar volgende poging: een uur later, dan twee uur, dan vier, tot een dag. De pagina van de database toont de overgeslagen tabellen onder **Overgeslagen tabellen**. **Nu verzamelen** vraagt ze allemaal meteen opnieuw op, net als een wijziging in de tabellen van de omgeving of in de app die ze leest. Sluit een tabel uit om haar niet meer te lezen.

Controles draaien als alleen-lezen SQL op het TDS-endpoint van de omgeving, op poort 1433 of 5558, aangemeld als dezelfde app. Het staat aan, tenzij een beheerder het heeft uitgezet. Waar toegangsbeheer op gebruikersniveau ervoor aan staat, heeft de rol van de app de bevoegdheid **Allow user to access TDS endpoint** nodig. De SQL ervan kent geen reguliere expressies, geen `WITH` en geen steekproef, dus een controle daar leest elke rij.
:::

## TLS naar PostgreSQL, Redshift en MySQL

De verbindingsreeks zegt of OneUptime TLS gebruikt, en wat het controleert. Overal waar een PostgreSQL- of Redshift-reeks om TLS vraagt, controleert OneUptime het certificaat en de host die het noemt, dus `sslmode=require` is even streng als `sslmode=verify-full`, anders dan in `psql`.

| PostgreSQL en Redshift | MySQL en MariaDB | Wat het doet |
| --- | --- | --- |
| `sslmode=require`, `sslmode=verify-ca` of `sslmode=verify-full` | `ssl-mode=VERIFY_IDENTITY` | Maakt verbinding via TLS, en alleen met een database waarvan het certificaat vertrouwd is en de host uit de verbindingsreeks noemt. |
| | `ssl-mode=VERIFY_CA` met `ssl-ca` | Maakt verbinding via TLS, en alleen met een database waarvan het certificaat is ondertekend door de instantie in `ssl-ca`, welke host het ook noemt. |
| `sslmode=no-verify` | `ssl-mode=REQUIRED` | Maakt verbinding via TLS en accepteert elk certificaat. Iemand tussen OneUptime en de database zou het wachtwoord en de gegevens kunnen lezen, dus gebruik het alleen op een netwerk dat je vertrouwt. |
| `sslmode=disable` | `ssl-mode=DISABLED` | Maakt verbinding zonder TLS. |
| Geen van deze | Geen van deze | Gebruikt TLS waar de database het aanbiedt, met elk certificaat, en maakt anders verbinding zonder TLS. |

Een certificaat is vertrouwd wanneer een openbare certificeringsinstantie het heeft ondertekend. Voor een certificaat dat je eigen instantie heeft ondertekend, maak je verbinding via een sonde en noem je het bestand met het certificaat van die instantie, met het pad op de sonde: voeg `sslrootcert=/path/to/ca.pem` toe aan een PostgreSQL- of Redshift-reeks, of `ssl-ca=/path/to/ca.pem` aan een MySQL-reeks. Als je OneUptime zelf host, kun je in plaats daarvan voor elke verbinding tegelijk [je eigen certificeringsinstantie vertrouwen](/docs/self-hosted/private-network-access#uw-eigen-certificeringsinstantie-vertrouwen).

## Wat wordt gelezen, en hoe vaak

| Wat | Wanneer |
| --- | --- |
| Tabellen, views, kolommen, rijen, grootte en laatste wijziging | Elke vijf minuten |
| Controles | Elke 15 minuten, elk uur, elke 6 uur of elke dag, zoals elke controle aangeeft |
| Herkomst en laatste leesacties uit de querygeschiedenis | Eens per uur, terug tot de vorige uitlezing |

Elk statement draait alleen-lezen, met een statement- en lock-time-out waar de engine die heeft. Een verzoek dat bij Snowflake, Databricks, BigQuery, Athena, ClickHouse of Dataverse even wordt geweigerd of mislukt, met een 429, een 503 of een eigen antwoord dat het er te druk is, wordt opnieuw verstuurd, hoogstens twee keer en binnen een minuut wachttijd per verzamelronde, en nooit op een manier waardoor een statement twee keer zou kunnen draaien. De verbindingsreeks wordt nooit gelogd en uit elke foutmelding gehaald. Een statistiek die de login niet mag lezen, wordt weggelaten met een waarschuwing op de database; de verzamelronde mislukt er nooit door. Verbindingen met privéadressen worden geweigerd op OneUptime Cloud: gebruik een sonde.

## Een database beheren

Elke database heeft een pagina **Instellingen**: kies **Instellingen** in de rij ervan onder **Databases**, of in het menu ervan.

- **Details bewerken** geeft hem een andere naam. Gegevensbeveiliging toont dezelfde naam.
- **Verbinding wijzigen** geeft hem een nieuwe login, een andere sonde of een Database Agent. Een opgeslagen verbindingsreeks wordt nooit meer getoond: laat het veld leeg om hem te behouden. Wanneer je een database naar een Database Agent overzet, wordt de opgeslagen verbindingsreeks gewist, tenzij Gegevensbeveiliging er steekproeven van de inhoud van de database mee neemt.
- **Stoppen met bewaken**, op het **Overzicht** ervan, stopt een tijd met lezen en behoudt de tabellen en hun geschiedenis. **Opnieuw bewaken** begint weer. Tot die weer is gelezen, tonen de tabellen **Niet bewaakt** in plaats van hoe vers ze zijn: geen ervan heet te laat, en een dataproduct wordt beoordeeld op de andere tabellen ervan.
- **Verwijderen uit Data Observability** stopt met lezen en vergeet de tabellen, hun controles en hun geschiedenis. Gegevensbeveiliging behoudt de database, de verbinding ervan en wat de scans hebben gevonden, en hij wordt opnieuw aangeboden onder **Databases die u kunt koppelen**.
- **Database verwijderen** verwijdert hem uit OneUptime, samen met wat Data Observability en Gegevensbeveiliging ervan bewaren. De bevestiging somt eerst op wat er verdwijnt.

Een database hier is ook een gegevensopslag van Gegevensbeveiliging. Zolang Gegevensbeveiliging erop steunt (het heeft de database gevonden, iemand heeft hem daar toegevoegd, of er horen bevindingen, problemen, scans, eigenaren of een vermelding in het verwerkingsregister bij), kan alleen iemand die gegevensopslagen van Gegevensbeveiliging mag verwijderen hem verwijderen, en kan alleen iemand die ze mag bewerken de verbinding wijzigen waarmee Gegevensbeveiliging steekproeven van de inhoud neemt. Instellingen zegt dat bij de betreffende knop. Monitoren die een database bewaken, blijven bestaan als hij verdwijnt: verwijder ze in **Monitoren**.

## Read replica's

Een read replica van PostgreSQL of SQL Server verhoogt haar schrijftellers niet, dus een tabel daar kan ongewijzigd lijken terwijl ze wijzigt. OneUptime ziet dat het een replica is, laat de tellers weg, meldt dat op de database en valt terug op de grootte en rijen van de tabel. Koppel waar mogelijk de primary, of geef een [freshness-kolom](/docs/data-observability/table-health) op voor de tabellen die ertoe doen.

## Opslagpaden

Niet alles waar je op vertrouwt staat in een database. Een export die elke nacht in een bucket landt, is net zo laat of net zo kort als elke tabel. Kies onder **Opslagpaden** de optie **Paden bewerken** voor een bucket die je [cloudkoppeling](/docs/telemetry/cloud-accounts) heeft gevonden, op Amazon S3, Google Cloud Storage of een Azure-opslagaccount, en noem de paden die ertoe doen, één per regel. Begin bij Azure elk pad met de naam van de container.

Elk pad verschijnt dan onder **Tabellen**: het nieuwste object is het moment van de laatste wijziging, de objecten zijn de rijen en hun grootte is de grootte, en dezelfde waarschuwingen gelden. Alleen namen, groottes en tijden worden gelezen, nooit een object. Een pad met meer dan 10000 objecten heeft geen exact aantal, geen exacte grootte en geen exact nieuwste object, en meldt dat: noem een smaller pad.

## Probleemoplossing

- **De database toont Database Agent niet gereed.** De agent kan hem nu niet lezen, en de pagina van de database zegt waarom: er is geen Database Agent verbonden met zijn server, of de agent staat uit voor Data Observability (`ONEUPTIME_DATA_OBSERVABILITY=true` zet hem aan), heeft niets van zich laten horen, is te oud (voer zijn `install.sh` opnieuw uit) of staat op een server die geen PostgreSQL of MySQL is.
- **De database toont Mislukt.** De melding zegt waarom: een host die OneUptime niet kan bereiken, een geweigerde login, een TLS-modus die de server niet accepteert. Koppel een database binnen je netwerk via een sonde. Bij Snowflake, Databricks, BigQuery, Athena, ClickHouse en Dataverse noemt de melding wat er werd gelezen, de eigen foutcode en foutmelding van de dienst, en het verzoek- of query-ID dat de support van de dienst kan terugvinden, als de dienst er een geeft. **Nu verzamelen** probeert het meteen opnieuw, en de pagina laat zien hoe het is gegaan.
- **Tabellen tonen geen laatste wijziging.** De login kan de statistieken van de engine niet lezen: verleen wat het tabblad van je engine opsomt, of wacht tot de rijen van een tabel twee keer zijn gewijzigd.
- **Er ontbreekt een tabel.** Die staat in een schema dat de login niet mag gebruiken, of is op de database uitgesloten. Verleen `USAGE` op het schema, of verwijder de uitsluiting.
- **Een MySQL-tabel heeft geen kolommen.** De login heeft `REFERENCES` nodig, zoals hierboven: het toont de kolommen van een tabel zonder enige leestoegang tot haar rijen.
- **Een Dataverse-omgeving zegt dat ze de app heeft geweigerd.** Voeg de app als toepassingsgebruiker toe aan de omgeving, met een beveiligingsrol die de tabellen mag lezen, zoals op het tabblad Microsoft Dataverse.
- **Een Dataverse-tabel wordt overgeslagen.** Dataverse kon haar niet lezen, en **Overgeslagen tabellen** op de pagina van de database zegt waarom, in de eigen woorden van Dataverse. Mag de beveiligingsrol van de app de tabel niet lezen, geef de rol dan leestoegang en kies daarna **Nu verzamelen**: elke overgeslagen tabel wordt meteen opnieuw opgevraagd.
- **Er ontbreekt een Dataverse-tabel.** Alleen de belangrijkste bedrijfstabellen en je eigen aangepaste tabellen worden bewaakt. Noem de tabel in `tables`, bij haar logische naam.

## Volgende stappen

:::cards
- [Gezondheid van tabellen](/docs/data-observability/table-health): Wat elke verzamelronde over elke tabel leert, en de waarschuwingen die ze aanbeveelt.
- [Controles en reconciliaties](/docs/data-observability/checks): Regels voor wat een tabel bevat.
:::
