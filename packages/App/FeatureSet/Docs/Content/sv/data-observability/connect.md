# Anslut en databas

Dataobserverbarhet läser varje databas med en inloggning som bara läser dess katalog: vilka tabeller och vyer den innehåller, deras kolumner, rader och storlek, och när de ändrades. Den här sidan anger det minsta som varje motor behöver, hur du håller anslutningssträngen inom ditt nätverk med en sond eller med den Database Agent som du redan kör, och hur du senare ändrar, tar bort eller raderar en databas.

## Innan du börjar

- **En roll som kan ansluta databaser**: Projektägare, Projektadministratör eller Telemetriadministratör.
- **En inloggning som bara kan läsa**, skapad med satserna nedan. Kontroller som du lägger till senare läser rader i de tabeller de kontrollerar, så ge inloggningen `SELECT` på de tabellerna först när du lägger till en.

## Välj vem som ansluter

Under **Dataobserverbarhet > Databaser** väljer du **Anslut en databas**, och sedan:

- **OneUptime ansluter**: klistra in en anslutningssträng. Den lagras krypterad, används bara av OneUptimes workers och visas aldrig igen.
- **En sond i mitt nätverk ansluter**: välj en av dina sonder och ange namnet på den miljövariabel på sonden som innehåller anslutningssträngen, till exempel `ORDERS_DB_URL`. Anslutningssträngen lämnar aldrig ditt nätverk. Se [Anpassade sonder](/docs/probe/custom-probe).
- **Min Database Agent ansluter**: välj den databasserver som dess [Database Agent](/docs/telemetry/databases) redan körs bredvid, och ange den databas på servern som ska läsas (eller lämna databasnamnet tomt för MySQL och MariaDB för att övervaka alla databaser som dess inloggning kan läsa). Agenten läser den med inloggningar från sin egen miljö, så ingen inloggning sparas i OneUptime. Se [Via en Database Agent](#via-en-database-agent).

En databas som redan är ansluten för Datasäkerhet övervakas också, utan något att ansluta, och detsamma gäller varje BigQuery-dataset som din [molnanslutning](/docs/telemetry/cloud-accounts) har hittat.

## Databaser du kan ansluta

**Databaser du kan ansluta**, under **Databaser**, listar det som ditt projekt redan känner till och som ingen har anslutit: databaser som dina spår pratar med, sådana i dina molnkonton och sådana som databasövervakning bevakar. **Anslut** startar formuläret utifrån det som är känt om var och en, med en anslutningssträng att fylla i. **Avfärda** hindrar en från att komma tillbaka. Ingenting läses förrän du ansluter den.

## Via en Database Agent

En Database Agent når redan sin databasserver och skickar dess mätvärden. Den kan även läsa serverns PostgreSQL-, MySQL- och MariaDB-databaser för Dataobserverbarhet, när dess ägare slår på det: lägg till `ONEUPTIME_DATA_OBSERVABILITY=true` i agentens `.env` och kör `docker compose up -d`. Tills dess listas agenten med **Dataobserverbarhet avstängd**, och en databas som är ansluten via den säger vad du ska göra.

OneUptime talar om för agenten vilken databas den ska läsa (eller alla åtkomliga icke-systemdatabaser på en MySQL- eller MariaDB-server när ingen databas anges) och vilka kontroller som ska köras, var och en med sin typ och den tabell och de kolumner den läser. Det skickar aldrig en sats eller en inloggning. Agenten bygger varje sats själv, utifrån samma fasta former som OneUptimes egna collectorer använder, och kör var och en i en transaktion med enbart läsbehörighet och en gräns på 30 sekunder. Den kör en kontroll bara när varje tabell och kolumn som kontrollen nämner finns i katalogen som den just har läst, binder varje värde som kontrollen jämför med och skickar tillbaka ett tal per kontroll, aldrig en rad. Kontroller av typen **Anpassad SQL** och **Rader som misslyckas** körs bara där agentens ägare anger `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true`; på andra ställen säger de det, och alla andra kontroller körs.

Agenten läser katalogen med `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME`, eller med collectorns inloggning, och kör kontroller med `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME`, eller med katalogens inloggning: ge var och en bara det som flikarna nedan listar för den. Agentens README listar alla variabler.

## En inloggning som bara kan läsa, per motor

:::tabs
@tab PostgreSQL
```sql
CREATE ROLE oneuptime_reader LOGIN PASSWORD '...';
GRANT CONNECT ON DATABASE orders TO oneuptime_reader;
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
```

Kräver PostgreSQL 10 eller senare. Anslutningssträngen: `postgres://oneuptime_reader:...@orders-db.internal:5432/orders?sslmode=require`. OneUptime läser `pg_class`, `pg_stat_user_tables` och `pg_attribute`: en tabell har ändrats när dess räknare för insert, update eller delete har rört sig, och lästs när dess skanningsräknare har gjort det.
@tab MySQL och MariaDB
```sql
CREATE USER 'oneuptime_reader'@'%' IDENTIFIED BY '...';
GRANT SHOW VIEW, REFERENCES ON orders.* TO 'oneuptime_reader'@'%';
GRANT SELECT ON performance_schema.table_io_waits_summary_by_table TO 'oneuptime_reader'@'%';
```

Kräver MySQL 5.7 eller senare, eller MariaDB 10.1 eller senare. `performance_schema` låter OneUptime se skrivningar och läsningar mellan insamlingarna; utan den visar `information_schema.TABLES` ändå när varje tabell senast ändrades. Ange en databas för att bara övervaka den, eller utelämna den (och ge behörighet på `*.*` i stället för `orders.*`) för att övervaka alla databaser som inloggningen kan läsa utom serverns egna.
@tab SQL Server
```sql
CREATE LOGIN oneuptime_reader WITH PASSWORD = '...';
CREATE USER oneuptime_reader FOR LOGIN oneuptime_reader;
GRANT VIEW DEFINITION TO oneuptime_reader;
GRANT VIEW DATABASE STATE TO oneuptime_reader;
```

`VIEW DATABASE STATE` låter OneUptime läsa storlekar, senaste uppdateringar och senaste läsningar.
@tab Amazon Redshift
```sql
CREATE USER oneuptime_reader PASSWORD '...';
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
ALTER USER oneuptime_reader SYSLOG ACCESS UNRESTRICTED;
```

Anslut med en PostgreSQL-anslutningssträng till klustrets eller arbetsgruppens endpoint, till exempel `postgres://oneuptime_reader:...@cluster.abc123.us-east-1.redshift.amazonaws.com:5439/dev?sslmode=require`. `SYSLOG ACCESS UNRESTRICTED` låter OneUptime läsa antal rader och storlekar, alla användares senaste skrivningar och läsningar, och härkomst från frågeloggen. Utan den visar ändringar i en tabells rader ändå när den ändrades.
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

Snowflake läses via sitt SQL-API med nyckelparsautentisering. Anslut med JSON:

```json
{ "account": "myorg-myaccount", "user": "ONEUPTIME_READER", "privateKey": "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----", "database": "ANALYTICS", "warehouse": "CHECKS_WH", "role": "ONEUPTIME_READER" }
```

Katalogen läses med `SHOW`, som inte behöver något warehouse, så insamlingen kostar inga krediter. Bara kontroller körs i warehouset, enligt det schema du ger dem.
@tab Google BigQuery
Varje dataset som din molnanslutning har hittat övervakas med den anslutningens tjänstkonto. Ge det **BigQuery Metadata Viewer** och **BigQuery Job User** på projektet för att läsa katalogen, **BigQuery Data Viewer** på de tabeller som dina kontroller läser, och **BigQuery Resource Viewer** för härkomst från dess jobb.

Varje insamling läser datasetets `__TABLES__` (rader, byte och senaste ändring, utan kostnad) och dess `INFORMATION_SCHEMA.COLUMNS` (debiteras enligt BigQuerys minimum på 10 MB). För att ansluta ett dataset utan molnanslutning anger du JSON med en tjänstkontonyckel:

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

ClickHouse läses via sitt HTTP-gränssnitt, port 8443 med TLS (ClickHouse Cloud) eller 8123 utan: `clickhouse://oneuptime_reader:...@abc123.us-east-1.aws.clickhouse.cloud:8443/analytics`. Ange en databas för att bara övervaka den, eller utelämna den för att övervaka alla databaser utom serverns egna. `system.parts` låter OneUptime se varje insert (en merge räknas inte), `system.part_log`, där servern för den, ger tidpunkten för varje insert, och `system.query_log` ger senaste läsningar och härkomst en gång i timmen. Varje sats körs med enbart läsbehörighet, så inte ens en inloggning som skulle kunna skriva kan göra det.
@tab Databricks
```sql
GRANT USE CATALOG, BROWSE ON CATALOG main TO `oneuptime-reader`;
GRANT USE SCHEMA ON CATALOG main TO `oneuptime-reader`;
GRANT USE CATALOG ON CATALOG system TO `oneuptime-reader`;
GRANT USE SCHEMA, SELECT ON SCHEMA system.access TO `oneuptime-reader`;
```

En katalog i Unity Catalog är en databas. Anslut med ett tjänsthuvudnamn, eller med en personlig åtkomsttoken som `"token"` i stället för `clientId` och `clientSecret`:

```json
{ "host": "adb-1234567890123456.7.azuredatabricks.net", "clientId": "...", "clientSecret": "...", "catalog": "main", "warehouseId": "abc123def456" }
```

Katalogen, dess kolumner och varje Delta-tabells senaste commit kommer från Unity Catalogs REST-API utan något SQL-warehouse, så insamlingen kostar ingen beräkningskapacitet. Kontroller, samt härkomst och senaste läsningar från `system.access.table_lineage` en gång i timmen, körs i det SQL-warehouse som du anger; ge tjänsthuvudnamnet **Can use** på det.
@tab Oracle
```sql
CREATE USER oneuptime_reader IDENTIFIED BY "...";
GRANT CREATE SESSION TO oneuptime_reader;
GRANT READ ON sales.orders TO oneuptime_reader;
GRANT SELECT_CATALOG_ROLE TO oneuptime_reader;
```

Kräver Oracle Database 12.1 eller senare. Oracle läses över sitt eget protokoll, utan någon Oracle-klient att installera: `oracle://oneuptime_reader:...@orders-db.internal:1521/ORCLPDB1`. Inloggningen ser de tabeller den får läsa: ge `READ` på varje tabell som ska bevakas, vilket låter den fråga mot dem men aldrig låsa eller ändra dem. `SELECT_CATALOG_ROLE` låter OneUptime läsa varje tabells storlek, och `ALL_TAB_MODIFICATIONS` ger varje tabells inserts, updates och deletes sedan dess senaste statistik, och när den senast ändrades.
@tab Amazon Athena
En Glue-databas är en databas. Dess tabeller och vyer, deras kolumner och statistik och varje Iceberg-tabells senaste commit kommer från Glue Data Catalogs API, som inte läser några data och inte kostar något. Kontroller körs som Athena-frågor i den workgroup du anger. Anslut med nycklarna för en IAM-användare eller -roll som får anropa `glue:GetDatabase` och `glue:GetTables` och för kontroller köra Athena-frågor i workgroupen med läsåtkomst till tabellernas data:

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

Kräver MongoDB 4.4 eller senare. MongoDB läses med sin egen drivrutin: `mongodb+srv://oneuptime_reader:...@cluster0.example.mongodb.net/` eller `mongodb://` med ett replica sets värdar. En databas i sökvägen är den enda som bevakas; utan en bevakas varje databas som inloggningen får läsa, och `{ role: "read", db: "orders" }` i stället för `readAnyDatabase` begränsar den till en. Varje samlings dokument, storlek och skrivningar kommer från `$collStats`, och när den senast fick ett dokument från dess nyaste `_id`. Dess fält kommer från validatorns JSON-schema, annars från namnen och typerna på fälten i dess 100 nyaste dokument, beräknade i databasen så att inget värde lämnar den. Dokument läses på en sekundär där det finns en, och en anpassad kontroll är en aggregeringspipeline som JSON.
@tab Microsoft Dataverse
OneUptime loggar in i miljön som en app. Registrera en i Microsoft Entra ID och ge den en klienthemlighet. Lägg sedan till den i miljön som en programanvändare: i Power Platform admin center öppnar du miljön och sedan **Settings** > **Users + permissions** > **Application users** > **New app user**. Ge den en säkerhetsroll som får läsa de tabeller som du bevakar.

Anslut med JSON:

```json
{ "environmentUrl": "https://contoso.crm.dynamics.com", "tenantId": "72f988bf-86f1-41af-91ab-2d7cd011db47", "clientId": "11111111-2222-3333-4444-555555555555", "clientSecret": "..." }
```

Eller med en Dataverse-anslutningssträng, som dess SDK:er tar emot den: `AuthType=ClientSecret;Url=https://contoso.crm.dynamics.com;ClientId=...;ClientSecret=...`. Utelämna tenanten så talar miljön om vilken den hör till.

En miljö har hundratals egna tabeller, så bara dessa bevakas: de centrala affärstabellerna (`account`, `contact`, `lead`, `opportunity`, `quote`, `salesorder`, `invoice`, `product`, `incident`, `email`, `phonecall`, `appointment`, `task` och `annotation`) och dina egna anpassade tabeller. Tabellerna i Microsofts appar, vars namn börjar med `msdyn_`, `adx_` eller ett annat `ms`-prefix, utelämnas. Ange vilken annan tabell som helst med dess logiska namn för att bevaka den också: `"tables": ["msdyn_workorder", "systemuser"]`.

Var femte minut ger Web API varje tabells definition, dess rader och dess nyaste `modifiedon`, som är när den senast ändrades. Raderna kommer från den räkning som Dataverse gör en gång per dygn, så de ligger upp till ett dygn efter. Kolumnerna läses en gång i timmen. Varje insamling gör två begäranden, och en till per bevakad tabell, mot appens gräns på 6 000 begäranden på fem minuter. En begäran som tillfälligt misslyckas hos Dataverse, eller där Dataverse ber om att vänta några sekunder, skickas igen, högst två gånger; när Dataverse ber om att vänta längre väntar resten av läsningarna till nästa insamling. Kan Dataverse inte läsa en tabell utelämnas bara den, med Dataverses egna felkod och meddelande, och den hoppas över till nästa försök: en timme senare, sedan två timmar, sedan fyra, upp till ett dygn. Databasens sida listar de överhoppade tabellerna under **Överhoppade tabeller**. **Samla in nu** frågar efter alla igen på en gång, och det gör även en ändring av miljöns tabeller eller av appen som läser dem. Undanta en tabell för att sluta läsa den.

Kontroller körs som SQL med enbart läsbehörighet mot miljöns TDS-endpoint, på port 1433 eller 5558, inloggade som samma app. Den är påslagen om inte en administratör har stängt av den. Där åtkomstkontroll på användarnivå är påslagen för den behöver appens roll behörigheten **Allow user to access TDS endpoint**. Dess SQL har inga reguljära uttryck, inget `WITH` och inget stickprov, så en kontroll där läser varje rad.
:::

## TLS till PostgreSQL, Redshift och MySQL

Anslutningssträngen säger om OneUptime använder TLS och vad som kontrolleras. Överallt där en PostgreSQL- eller Redshift-sträng begär TLS kontrollerar OneUptime certifikatet och den värd det anger, så `sslmode=require` är lika strängt som `sslmode=verify-full`, till skillnad från i `psql`.

| PostgreSQL och Redshift | MySQL och MariaDB | Vad det gör |
| --- | --- | --- |
| `sslmode=require`, `sslmode=verify-ca` eller `sslmode=verify-full` | `ssl-mode=VERIFY_IDENTITY` | Ansluter över TLS, och bara till en databas vars certifikat är betrott och anger värden i anslutningssträngen. |
| | `ssl-mode=VERIFY_CA` med `ssl-ca` | Ansluter över TLS, och bara till en databas vars certifikat är signerat av utfärdaren i `ssl-ca`, vilken värd det än anger. |
| `sslmode=no-verify` | `ssl-mode=REQUIRED` | Ansluter över TLS och godtar vilket certifikat som helst. Någon mellan OneUptime och databasen skulle kunna läsa lösenordet och datan, så använd det bara i ett nätverk du litar på. |
| `sslmode=disable` | `ssl-mode=DISABLED` | Ansluter utan TLS. |
| Inget av dessa | Inget av dessa | Använder TLS där databasen erbjuder det, med vilket certifikat som helst, och ansluter annars utan TLS. |

Ett certifikat är betrott när en offentlig certifikatutfärdare har signerat det. För ett som din egen utfärdare har signerat ansluter du via en sond och anger filen med utfärdarens certifikat, med dess sökväg på sonden: lägg till `sslrootcert=/path/to/ca.pem` i en PostgreSQL- eller Redshift-sträng, eller `ssl-ca=/path/to/ca.pem` i en MySQL-sträng. Om du driver OneUptime själv kan du i stället [lita på din egen certifikatutfärdare](/docs/self-hosted/private-network-access#lita-på-din-egen-certifikatutfärdare) för alla anslutningar på en gång.

## Vad som läses, och hur ofta

| Vad | När |
| --- | --- |
| Tabeller, vyer, kolumner, rader, storlek och senaste ändring | Var femte minut |
| Kontroller | Var 15:e minut, varje timme, var 6:e timme eller varje dag, enligt vad var och en anger |
| Härkomst och senaste läsningar från frågehistoriken | En gång i timmen, tillbaka till den senaste läsningen |

Varje sats körs med enbart läsbehörighet, med en tidsgräns för satser och lås där motorn har sådana. En begäran som tillfälligt avvisas eller misslyckas hos Snowflake, Databricks, BigQuery, Athena, ClickHouse eller Dataverse, med en 429, en 503 eller tjänstens eget besked om att den är för upptagen, skickas igen, högst två gånger och inom en minuts väntan per insamling, och aldrig på ett sätt som skulle kunna köra en sats två gånger. Anslutningssträngen loggas aldrig och tas bort ur varje felmeddelande. En statistik som inloggningen inte får läsa utelämnas med en varning på databasen; insamlingen misslyckas aldrig på grund av det. Anslutningar till privata adresser nekas i OneUptime Cloud: använd en sond.

## Hantera en databas

Varje databas har en sida **Inställningar**: välj **Inställningar** på dess rad under **Databaser**, eller i dess meny.

- **Redigera detaljer** byter namn på den. Datasäkerhet visar samma namn.
- **Ändra anslutning** ger den en ny inloggning, en annan sond eller en Database Agent. En sparad anslutningssträng visas aldrig igen: lämna fältet tomt för att behålla den. Om du flyttar en databas till en Database Agent raderas dess sparade anslutningssträng, om inte Datasäkerhet tar stickprov av databasens innehåll med den.
- **Sluta bevaka**, på dess **Översikt**, slutar läsa den ett tag och behåller dess tabeller och deras historik. **Bevaka igen** börjar igen. Tills den har lästs igen visar dess tabeller **Bevakas inte** i stället för hur färska de är: ingen av dem kallas sen, och en dataprodukt bedöms efter sina andra tabeller.
- **Ta bort från Dataobserverbarhet** slutar läsa den och glömmer dess tabeller, deras kontroller och deras historik. Datasäkerhet behåller databasen, dess anslutning och det som skanningarna hittade, och den erbjuds igen under **Databaser du kan ansluta**.
- **Ta bort databas** raderar den från OneUptime, tillsammans med det som Dataobserverbarhet och Datasäkerhet har sparat om den. Bekräftelsen listar först vad som försvinner.

En databas här är också ett datalager i Datasäkerhet. Så länge Datasäkerhet är beroende av den (den hittade databasen, någon lade till den där, eller den har fynd, problem, skanningar, ägare eller en post i registret över behandling om sig), kan bara den som får ta bort Datasäkerhets datalager ta bort den, och bara den som får redigera dem kan ändra anslutningen som Datasäkerhet tar stickprov av innehållet med. Inställningar säger det vid knappen det gäller. Monitorer som bevakar en databas behålls när den försvinner: ta bort dem under **Monitorer**.

## Läsrepliker

En läsreplik i PostgreSQL eller SQL Server flyttar inte sina skrivräknare, så en tabell där kan se oförändrad ut medan den ändras. OneUptime ser att det är en replik, utelämnar räknarna, säger det på databasen och faller tillbaka på tabellens storlek och rader. Anslut primärservern där du kan, eller ange en [aktualitetskolumn](/docs/data-observability/table-health) för de tabeller som är viktiga.

## Lagringssökvägar

Inte allt du är beroende av finns i en databas. En export som landar i en bucket varje natt är lika sen, eller lika kort, som vilken tabell som helst. Under **Lagringssökvägar** väljer du **Redigera sökvägar** för en bucket som din [molnanslutning](/docs/telemetry/cloud-accounts) har hittat, i Amazon S3, Google Cloud Storage eller ett Azure-lagringskonto, och anger de sökvägar som är viktiga, en per rad. I Azure börjar du varje med containerns namn.

Varje sökväg visas sedan under **Tabeller**: dess nyaste objekt är när den senast ändrades, dess objekt är dess rader och deras storlek dess storlek, och samma larm gäller. Bara namn, storlekar och tider läses, aldrig ett objekt. En sökväg med fler än 10000 objekt har inget exakt antal, ingen exakt storlek och inget exakt nyaste objekt, och säger det: ange en smalare.

## Felsökning

- **Databasen visar Database Agent inte redo.** Agenten kan inte läsa den nu, och databasens sida säger varför: dess server har ingen Database Agent ansluten, eller agenten är avstängd för Dataobserverbarhet (`ONEUPTIME_DATA_OBSERVABILITY=true` slår på den), har inte hörts av, är för gammal (kör dess `install.sh` igen) eller körs på en server som varken är PostgreSQL eller MySQL.
- **Databasen visar Misslyckades.** Dess meddelande säger varför: en värd som OneUptime inte kan nå, en inloggning som nekades, ett TLS-läge som servern inte accepterar. Anslut en databas inuti ditt nätverk via en sond. För Snowflake, Databricks, BigQuery, Athena, ClickHouse och Dataverse anger meddelandet vad som lästes, tjänstens egna felkod och felmeddelande, och id:t för begäran eller frågan som tjänstens support kan spåra, om tjänsten ger ett. **Samla in nu** försöker igen direkt, och sidan visar hur det gick.
- **Tabeller visar ingen senaste ändring.** Inloggningen kan inte läsa motorns statistik: bevilja det som fliken för din motor listar, eller vänta tills en tabells rader har ändrats två gånger.
- **En tabell saknas.** Den ligger i ett schema som inloggningen inte får använda, eller så är den undantagen i databasen. Bevilja `USAGE` på dess schema, eller ta bort undantaget.
- **En MySQL-tabell har inga kolumner.** Inloggningen behöver `REFERENCES`, som ovan: den visar en tabells kolumner utan att ge någon läsning av dess rader.
- **En Dataverse-miljö säger att den nekade appen.** Lägg till appen i miljön som en programanvändare, med en säkerhetsroll som får läsa tabellerna, som på fliken Microsoft Dataverse.
- **En Dataverse-tabell hoppas över.** Dataverse kunde inte läsa den, och **Överhoppade tabeller** på databasens sida säger varför, med Dataverses egna ord. Om appens säkerhetsroll inte får läsa tabellen ger du rollen läsåtkomst och väljer sedan **Samla in nu**: alla överhoppade tabeller efterfrågas igen på en gång.
- **En Dataverse-tabell saknas.** Bara de centrala affärstabellerna och dina egna anpassade tabeller bevakas. Ange den i `tables`, med dess logiska namn.

## Nästa steg

:::cards
- [Tabellhälsa](/docs/data-observability/table-health): Vad varje insamling lär sig om varje tabell, och de larm den rekommenderar.
- [Kontroller och avstämningar](/docs/data-observability/checks): Regler för vad en tabell innehåller.
:::
