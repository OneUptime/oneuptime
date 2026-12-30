# Eine Datenbank verbinden

Data Observability liest jede Datenbank mit einem Login, das nur ihren Katalog liest: welche Tabellen und Views sie enthält, deren Spalten, Zeilen und Größe und wann sie sich geändert haben. Diese Seite nennt das Minimum, das jede Engine braucht, zeigt, wie Sie die Verbindungszeichenfolge mit einer Sonde oder dem Database Agent, den Sie bereits betreiben, in Ihrem Netzwerk halten, und wie Sie eine Datenbank später ändern, entfernen oder löschen.

## Bevor Sie beginnen

- **Eine Rolle, die Datenbanken verbinden darf**: Projektinhaber, Projektadministrator oder Telemetrie-Administrator.
- **Ein schreibgeschütztes Login**, angelegt mit den Anweisungen unten. Prüfungen, die Sie später hinzufügen, lesen Zeilen der Tabellen, die sie prüfen; geben Sie dem Login `SELECT` auf diese Tabellen also erst, wenn Sie eine hinzufügen.

## Wählen, wer sich verbindet

Wählen Sie unter **Data Observability > Datenbanken** die Option **Datenbank verbinden** und dann:

- **OneUptime verbindet sich**: Fügen Sie eine Verbindungszeichenfolge ein. Sie wird verschlüsselt gespeichert, nur von den Workern von OneUptime verwendet und nie wieder angezeigt.
- **Eine Sonde in meinem Netzwerk verbindet sich**: Wählen Sie eine Ihrer Sonden und nennen Sie die Umgebungsvariable auf der Sonde, die die Verbindungszeichenfolge enthält, etwa `ORDERS_DB_URL`. Die Verbindungszeichenfolge verlässt Ihr Netzwerk nie. Siehe [Benutzerdefinierte Sonden](/docs/probe/custom-probe).
- **Mein Datenbank-Agent verbindet sich**: Wählen Sie den Datenbankserver, neben dem sein [Database Agent](/docs/telemetry/databases) bereits läuft, und nennen Sie die Datenbank darauf, die gelesen werden soll (oder lassen Sie den Datenbanknamen bei MySQL und MariaDB leer, um jede Datenbank zu überwachen, die sein Login lesen kann). Der Agent liest sie mit Logins aus seiner eigenen Umgebung, sodass kein Login in OneUptime gespeichert wird. Siehe [Über einen Database Agent](#über-einen-database-agent).

Eine Datenbank, die bereits für Datensicherheit verbunden ist, wird ebenfalls überwacht, ohne dass Sie etwas verbinden müssen, und ebenso jedes BigQuery-Dataset, das Ihre [Cloud-Verbindung](/docs/telemetry/cloud-accounts) gefunden hat.

## Datenbanken, die Sie verbinden könnten

**Datenbanken, die Sie verbinden könnten** unter **Datenbanken** listet auf, was Ihr Projekt bereits kennt und niemand verbunden hat: Datenbanken, mit denen Ihre Traces sprechen, solche in Ihren Cloud-Konten und solche, die Datenbank-Monitoring überwacht. **Verbinden** startet das Formular mit dem, was über jede bekannt ist, mit einer Verbindungszeichenfolge zum Ausfüllen. **Ausblenden** verhindert, dass eine wiederkommt. Es wird nichts gelesen, bis Sie sie verbinden.

## Über einen Database Agent

Ein Database Agent erreicht seinen Datenbankserver bereits und sendet dessen Metriken. Er kann die PostgreSQL-, MySQL- und MariaDB-Datenbanken dieses Servers auch für Data Observability lesen, sobald sein Betreiber das einschaltet: Fügen Sie `ONEUPTIME_DATA_OBSERVABILITY=true` zur `.env` des Agents hinzu und führen Sie `docker compose up -d` aus. Bis dahin wird der Agent mit **Data Observability aus** aufgeführt, und eine über ihn verbundene Datenbank sagt, was zu tun ist.

OneUptime teilt dem Agent mit, welche Datenbank er lesen soll (oder jede zugängliche Nicht-Systemdatenbank auf einem MySQL- oder MariaDB-Server, wenn keine Datenbank genannt ist) und welche Prüfungen fällig sind, jede mit ihrem Typ und der Tabelle und den Spalten, die sie liest. Es sendet nie eine Anweisung oder ein Login. Der Agent baut jede Anweisung selbst, aus denselben festen Formen, die auch die eigenen Collectors von OneUptime verwenden, und führt jede in einer schreibgeschützten Transaktion mit einem Limit von 30 Sekunden aus. Er führt eine Prüfung nur aus, wenn jede Tabelle und Spalte, die sie nennt, in dem Katalog steht, den er gerade gelesen hat, bindet jeden Wert, mit dem die Prüfung vergleicht, und sendet pro Prüfung eine Zahl zurück, nie eine Zeile. Prüfungen vom Typ **Benutzerdefiniertes SQL** und **Fehlerhafte Zeilen** laufen nur, wo der Betreiber des Agents `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true` setzt; anderswo sagen sie das, und jede andere Prüfung läuft.

Der Agent liest den Katalog mit `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME` oder dem Login des Collectors und führt Prüfungen mit `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME` oder dem Login des Katalogs aus: Geben Sie jedem nur, was die Tabs unten dafür auflisten. Die README des Agents listet jede Variable auf.

## Ein schreibgeschütztes Login, je Engine

:::tabs
@tab PostgreSQL
```sql
CREATE ROLE oneuptime_reader LOGIN PASSWORD '...';
GRANT CONNECT ON DATABASE orders TO oneuptime_reader;
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
```

Erfordert PostgreSQL 10 oder neuer. Die Verbindungszeichenfolge: `postgres://oneuptime_reader:...@orders-db.internal:5432/orders?sslmode=require`. OneUptime liest `pg_class`, `pg_stat_user_tables` und `pg_attribute`: Eine Tabelle hat sich geändert, wenn sich ihre Zähler für Einfügen, Aktualisieren oder Löschen bewegt haben, und wurde gelesen, wenn sich ihre Scan-Zähler bewegt haben.
@tab MySQL and MariaDB
```sql
CREATE USER 'oneuptime_reader'@'%' IDENTIFIED BY '...';
GRANT SHOW VIEW, REFERENCES ON orders.* TO 'oneuptime_reader'@'%';
GRANT SELECT ON performance_schema.table_io_waits_summary_by_table TO 'oneuptime_reader'@'%';
```

Erfordert MySQL 5.7 oder neuer oder MariaDB 10.1 oder neuer. Mit `performance_schema` sieht OneUptime Schreib- und Lesezugriffe zwischen den Erfassungen; ohne es sagt `information_schema.TABLES` trotzdem, wann sich jede Tabelle zuletzt geändert hat. Nennen Sie eine Datenbank, um nur sie zu überwachen, oder lassen Sie sie weg (und erteilen Sie Rechte auf `*.*` statt `orders.*`), um jede Datenbank zu überwachen, die das Login lesen kann, außer den eigenen des Servers.
@tab SQL Server
```sql
CREATE LOGIN oneuptime_reader WITH PASSWORD = '...';
CREATE USER oneuptime_reader FOR LOGIN oneuptime_reader;
GRANT VIEW DEFINITION TO oneuptime_reader;
GRANT VIEW DATABASE STATE TO oneuptime_reader;
```

Mit `VIEW DATABASE STATE` liest OneUptime Größen, letzte Aktualisierungen und letzte Lesezugriffe.
@tab Amazon Redshift
```sql
CREATE USER oneuptime_reader PASSWORD '...';
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
ALTER USER oneuptime_reader SYSLOG ACCESS UNRESTRICTED;
```

Verbinden Sie sich mit einer PostgreSQL-Verbindungszeichenfolge zum Endpunkt des Clusters oder der Arbeitsgruppe, etwa `postgres://oneuptime_reader:...@cluster.abc123.us-east-1.redshift.amazonaws.com:5439/dev?sslmode=require`. Mit `SYSLOG ACCESS UNRESTRICTED` liest OneUptime Zeilenzahlen und Größen, die letzten Schreib- und Lesezugriffe aller Benutzer und die Lineage aus dem Abfrageprotokoll. Ohne es zeigt eine Änderung der Zeilen einer Tabelle trotzdem, wann sie sich geändert hat.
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

Snowflake wird über seine SQL-API mit Schlüsselpaar-Authentifizierung gelesen. Verbinden Sie sich mit JSON:

```json
{ "account": "myorg-myaccount", "user": "ONEUPTIME_READER", "privateKey": "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----", "database": "ANALYTICS", "warehouse": "CHECKS_WH", "role": "ONEUPTIME_READER" }
```

Der Katalog wird mit `SHOW` gelesen, das kein Warehouse braucht, sodass die Erfassung keine Credits kostet. Nur Prüfungen laufen auf dem Warehouse, nach dem Zeitplan, den Sie ihnen geben.
@tab Google BigQuery
Jedes Dataset, das Ihre Cloud-Verbindung gefunden hat, wird mit dem Dienstkonto dieser Verbindung überwacht. Geben Sie ihm **BigQuery Metadata Viewer** und **BigQuery Job User** auf dem Projekt, um den Katalog zu lesen, **BigQuery Data Viewer** auf den Tabellen, die Ihre Prüfungen lesen, und **BigQuery Resource Viewer** für die Lineage aus seinen Jobs.

Jede Erfassung liest die Tabelle `__TABLES__` des Datasets (Zeilen, Bytes und letzte Änderung, kostenlos) und seine `INFORMATION_SCHEMA.COLUMNS` (abgerechnet mit dem Minimum von 10 MB bei BigQuery). Um ein Dataset ohne Cloud-Verbindung zu verbinden, geben Sie JSON mit einem Dienstkontoschlüssel an:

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

ClickHouse wird über seine HTTP-Schnittstelle gelesen, auf Port 8443 mit TLS (ClickHouse Cloud) oder 8123 ohne: `clickhouse://oneuptime_reader:...@abc123.us-east-1.aws.clickhouse.cloud:8443/analytics`. Nennen Sie eine Datenbank, um nur sie zu überwachen, oder lassen Sie sie weg, um jede Datenbank außer den servereigenen zu überwachen. Mit `system.parts` sieht OneUptime jedes Einfügen (ein Merge zählt nicht), `system.part_log` liefert, wo der Server es führt, den Zeitpunkt jedes Einfügens, und `system.query_log` liefert einmal pro Stunde die letzten Lesezugriffe und die Lineage. Jede Anweisung läuft schreibgeschützt, sodass selbst ein Login, das schreiben dürfte, es nicht kann.
@tab Databricks
```sql
GRANT USE CATALOG, BROWSE ON CATALOG main TO `oneuptime-reader`;
GRANT USE SCHEMA ON CATALOG main TO `oneuptime-reader`;
GRANT USE CATALOG ON CATALOG system TO `oneuptime-reader`;
GRANT USE SCHEMA, SELECT ON SCHEMA system.access TO `oneuptime-reader`;
```

Ein Katalog von Unity Catalog ist eine Datenbank. Verbinden Sie sich mit einem Service Principal oder mit einem persönlichen Zugriffstoken als `"token"` anstelle von `clientId` und `clientSecret`:

```json
{ "host": "adb-1234567890123456.7.azuredatabricks.net", "clientId": "...", "clientSecret": "...", "catalog": "main", "warehouseId": "abc123def456" }
```

Der Katalog, seine Spalten und der letzte Commit jeder Delta-Tabelle kommen aus der REST-API von Unity Catalog, ohne SQL-Warehouse, sodass die Erfassung keine Rechenleistung kostet. Prüfungen sowie Lineage und letzte Lesezugriffe aus `system.access.table_lineage`, einmal pro Stunde, laufen auf dem SQL-Warehouse, das Sie nennen; geben Sie dem Service Principal darauf **Can use**.
@tab Oracle
```sql
CREATE USER oneuptime_reader IDENTIFIED BY "...";
GRANT CREATE SESSION TO oneuptime_reader;
GRANT READ ON sales.orders TO oneuptime_reader;
GRANT SELECT_CATALOG_ROLE TO oneuptime_reader;
```

Erfordert Oracle Database 12.1 oder neuer. Oracle wird über sein eigenes Protokoll gelesen, ohne einen Oracle-Client zu installieren: `oracle://oneuptime_reader:...@orders-db.internal:1521/ORCLPDB1`. Der Login sieht die Tabellen, die er lesen darf: Erteilen Sie `READ` auf jede zu überwachende Tabelle; damit kann er sie abfragen, aber nie sperren oder ändern. `SELECT_CATALOG_ROLE` lässt OneUptime die Größe jeder Tabelle lesen, und `ALL_TAB_MODIFICATIONS` liefert die Inserts, Updates und Deletes jeder Tabelle seit ihrer letzten Statistik und wann sie sich zuletzt geändert hat.
@tab Amazon Athena
Eine Glue-Datenbank ist eine Datenbank. Ihre Tabellen und Views, deren Spalten und Statistiken sowie der letzte Commit jeder Iceberg-Tabelle kommen aus der API des Glue Data Catalog, die keine Daten liest und nichts kostet. Prüfungen laufen als Athena-Abfragen in der angegebenen Workgroup. Verbinden Sie sich mit den Schlüsseln eines IAM-Benutzers oder einer IAM-Rolle, die `glue:GetDatabase` und `glue:GetTables` aufrufen und für Prüfungen Athena-Abfragen in der Workgroup mit Lesezugriff auf die Daten der Tabellen ausführen dürfen:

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

Erfordert MongoDB 4.4 oder neuer. MongoDB wird über seinen eigenen Treiber gelesen: `mongodb+srv://oneuptime_reader:...@cluster0.example.mongodb.net/` oder `mongodb://` mit den Hosts eines Replica Sets. Eine Datenbank im Pfad ist die einzige, die überwacht wird; ohne eine wird jede Datenbank überwacht, die der Login lesen darf, und `{ role: "read", db: "orders" }` anstelle von `readAnyDatabase` beschränkt ihn auf eine. Dokumente, Größe und Schreibvorgänge jeder Collection kommen aus `$collStats`, und wann sie zuletzt ein Dokument aufgenommen hat, aus ihrer neuesten `_id`. Ihre Felder kommen aus dem JSON-Schema ihres Validators oder sonst aus den Namen und Typen der Felder ihrer 100 neuesten Dokumente, in der Datenbank ermittelt, sodass kein Wert sie verlässt. Dokumente werden auf einem Secondary gelesen, wo es einen gibt, und eine benutzerdefinierte Prüfung ist eine Aggregations-Pipeline als JSON.
@tab Microsoft Dataverse
OneUptime meldet sich bei der Umgebung als App an. Registrieren Sie eine in Microsoft Entra ID und geben Sie ihr ein Client-Secret. Fügen Sie sie dann der Umgebung als Anwendungsbenutzer hinzu: Öffnen Sie im Power Platform admin center die Umgebung und dann **Settings** > **Users + permissions** > **Application users** > **New app user**. Geben Sie ihr eine Sicherheitsrolle, die die Tabellen lesen darf, die Sie überwachen.

Verbinden Sie sich mit JSON:

```json
{ "environmentUrl": "https://contoso.crm.dynamics.com", "tenantId": "72f988bf-86f1-41af-91ab-2d7cd011db47", "clientId": "11111111-2222-3333-4444-555555555555", "clientSecret": "..." }
```

Oder mit einer Dataverse-Verbindungszeichenfolge, wie die SDKs von Dataverse sie erwarten: `AuthType=ClientSecret;Url=https://contoso.crm.dynamics.com;ClientId=...;ClientSecret=...`. Lassen Sie den Mandanten weg, und die Umgebung sagt, in welchem sie liegt.

Eine Umgebung enthält Hunderte eigener Tabellen, daher werden nur diese überwacht: die zentralen Geschäftstabellen (`account`, `contact`, `lead`, `opportunity`, `quote`, `salesorder`, `invoice`, `product`, `incident`, `email`, `phonecall`, `appointment`, `task` und `annotation`) und Ihre eigenen benutzerdefinierten Tabellen. Die Tabellen der Microsoft-Apps, deren Namen mit `msdyn_`, `adx_` oder einem anderen `ms`-Präfix beginnen, werden ausgelassen. Nennen Sie jede andere Tabelle mit ihrem logischen Namen, um auch sie zu überwachen: `"tables": ["msdyn_workorder", "systemuser"]`.

Alle fünf Minuten liefert die Web API die Definition jeder Tabelle, ihre Zeilen und den neuesten Wert von `modifiedon`, also wann sie sich zuletzt geändert hat. Die Zeilen stammen aus der Zählung, die Dataverse einmal pro Tag vornimmt, und hinken daher bis zu einem Tag hinterher. Die Spalten werden einmal pro Stunde gelesen. Jede Erfassung stellt zwei Anfragen und eine weitere pro überwachte Tabelle, angerechnet auf das Limit der App von 6.000 Anfragen in fünf Minuten. Eine Anfrage, die bei Dataverse kurzzeitig fehlschlägt oder für die Dataverse um ein paar Sekunden Wartezeit bittet, wird erneut gesendet, höchstens zweimal; bittet Dataverse um eine längere Wartezeit, warten die übrigen Lesevorgänge auf die nächste Erfassung. Eine Tabelle, die Dataverse nicht lesen kann, wird einzeln ausgelassen, mit dem Fehlercode und der Fehlermeldung von Dataverse selbst, und bis zu ihrem nächsten Versuch übersprungen: nach einer Stunde, dann nach zwei Stunden, dann nach vier, bis zu einem Tag. Die Seite der Datenbank listet die übersprungenen Tabellen unter **Übersprungene Tabellen** auf. **Jetzt erfassen** fragt sie alle sofort erneut ab, ebenso eine Änderung an den Tabellen der Umgebung oder an der App, die sie liest. Schließen Sie eine Tabelle aus, damit sie nicht mehr gelesen wird.

Prüfungen laufen als schreibgeschütztes SQL auf dem TDS-Endpunkt der Umgebung, auf Port 1433 oder 5558, angemeldet als dieselbe App. Der Endpunkt ist eingeschaltet, es sei denn, ein Administrator hat ihn ausgeschaltet. Wo dafür die Zugriffssteuerung auf Benutzerebene eingeschaltet ist, braucht die Rolle der App die Berechtigung **Allow user to access TDS endpoint**. Sein SQL kennt keine regulären Ausdrücke, kein `WITH` und keine Stichproben, sodass eine Prüfung dort jede Zeile liest.
:::

## TLS zu PostgreSQL, Redshift und MySQL

Die Verbindungszeichenfolge sagt, ob OneUptime TLS verwendet und was es dabei prüft. Überall, wo eine Zeichenfolge für PostgreSQL oder Redshift TLS verlangt, prüft OneUptime das Zertifikat und den darin genannten Host, `sslmode=require` ist also so streng wie `sslmode=verify-full`, anders als in `psql`.

| PostgreSQL und Redshift | MySQL und MariaDB | Was es bewirkt |
| --- | --- | --- |
| `sslmode=require`, `sslmode=verify-ca` oder `sslmode=verify-full` | `ssl-mode=VERIFY_IDENTITY` | Verbindet über TLS und nur mit einer Datenbank, deren Zertifikat vertrauenswürdig ist und den Host der Verbindungszeichenfolge nennt. |
| | `ssl-mode=VERIFY_CA` mit `ssl-ca` | Verbindet über TLS und nur mit einer Datenbank, deren Zertifikat die Zertifizierungsstelle in `ssl-ca` signiert hat, gleich welchen Host es nennt. |
| `sslmode=no-verify` | `ssl-mode=REQUIRED` | Verbindet über TLS und nimmt jedes Zertifikat an. Jemand zwischen OneUptime und der Datenbank könnte das Passwort und die Daten lesen, verwenden Sie es also nur in einem Netzwerk, dem Sie vertrauen. |
| `sslmode=disable` | `ssl-mode=DISABLED` | Verbindet ohne TLS. |
| Keines davon | Keines davon | Verwendet TLS, wo die Datenbank es anbietet, mit jedem Zertifikat, und verbindet sonst ohne TLS. |

Ein Zertifikat ist vertrauenswürdig, wenn eine öffentliche Zertifizierungsstelle es signiert hat. Für eines, das Ihre eigene Zertifizierungsstelle signiert hat, verbinden Sie über eine Sonde und nennen die Datei mit dem Zertifikat dieser Stelle mit ihrem Pfad auf der Sonde: Fügen Sie einer Zeichenfolge für PostgreSQL oder Redshift `sslrootcert=/path/to/ca.pem` hinzu, einer für MySQL `ssl-ca=/path/to/ca.pem`. Wenn Sie OneUptime selbst betreiben, können Sie stattdessen für alle Verbindungen auf einmal [Ihrer eigenen Zertifizierungsstelle vertrauen](/docs/self-hosted/private-network-access#ihrer-eigenen-zertifizierungsstelle-vertrauen).

## Was gelesen wird, und wie oft

| Was | Wann |
| --- | --- |
| Tabellen, Views, Spalten, Zeilen, Größe und letzte Änderung | Alle fünf Minuten |
| Prüfungen | Alle 15 Minuten, stündlich, alle 6 Stunden oder täglich, wie jede es angibt |
| Lineage und letzte Lesezugriffe aus dem Abfrageverlauf | Einmal pro Stunde, zurück bis zum letzten Lesen |

Jede Anweisung läuft schreibgeschützt, mit einem Timeout für Anweisungen und Sperren, wo die Engine sie kennt. Eine Anfrage, die Snowflake, Databricks, BigQuery, Athena, ClickHouse oder Dataverse kurzzeitig abweist oder die dort kurzzeitig fehlschlägt, mit einem 429, einem 503 oder der eigenen Antwort des Dienstes, dass er ausgelastet ist, wird erneut gesendet, höchstens zweimal und mit höchstens einer Minute Wartezeit pro Erfassung, und nie so, dass eine Anweisung zweimal laufen könnte. Die Verbindungszeichenfolge wird nie protokolliert und aus jeder Fehlermeldung entfernt. Eine Statistik, die das Login nicht lesen darf, wird mit einem Hinweis an der Datenbank ausgelassen, nie mit einer fehlgeschlagenen Erfassung. Verbindungen zu privaten Adressen werden bei OneUptime Cloud abgelehnt: Verwenden Sie eine Sonde.

## Eine Datenbank verwalten

Jede Datenbank hat eine Seite **Einstellungen**: Wählen Sie **Einstellungen** in ihrer Zeile unter **Datenbanken** oder in ihrem Menü.

- **Details bearbeiten** benennt sie um. Datensicherheit zeigt denselben Namen.
- **Verbindung ändern** gibt ihr ein neues Login, eine andere Sonde oder einen Database Agent. Eine gespeicherte Verbindungszeichenfolge wird nie wieder angezeigt: Lassen Sie das Feld leer, um sie zu behalten. Wechselt eine Datenbank zu einem Database Agent, wird ihre gespeicherte Verbindungszeichenfolge gelöscht, es sei denn, Datensicherheit entnimmt damit Stichproben des Inhalts der Datenbank.
- **Überwachung beenden** in ihrer **Übersicht** liest sie eine Weile nicht mehr und behält ihre Tabellen und deren Verlauf. **Wieder überwachen** startet erneut. Bis sie wieder gelesen wird, zeigen ihre Tabellen **Nicht überwacht** statt ihrer Aktualität: Keine von ihnen gilt als verspätet, und ein Datenprodukt wird nach seinen anderen Tabellen beurteilt.
- **Aus Data Observability entfernen** liest sie nicht mehr und verwirft ihre Tabellen, deren Prüfungen und deren Verlauf. Datensicherheit behält die Datenbank, ihre Verbindung und das, was ihre Scans gefunden haben, und sie wird wieder unter **Datenbanken, die Sie verbinden könnten** angeboten.
- **Datenbank löschen** löscht sie aus OneUptime, mitsamt dem, was Data Observability und Datensicherheit von ihr speichern. Die Bestätigung listet vorher auf, was dabei wegfällt.

Eine Datenbank hier ist zugleich ein Datenspeicher von Datensicherheit. Solange Datensicherheit sich auf sie stützt (sie hat die Datenbank gefunden, jemand hat sie dort hinzugefügt, oder sie enthält Befunde, Probleme, Scans, Eigentümer oder einen Eintrag im Verarbeitungsverzeichnis zu ihr), kann sie nur löschen, wer Datenspeicher von Datensicherheit löschen darf, und die Verbindung, mit der Datensicherheit Stichproben des Inhalts entnimmt, kann nur ändern, wer sie bearbeiten darf. Die Einstellungen sagen das an der jeweiligen Schaltfläche. Monitore, die eine Datenbank überwachen, bleiben erhalten, wenn sie entfernt wird: Löschen Sie sie unter **Monitore**.

## Lesereplikate

Ein Lesereplikat von PostgreSQL oder SQL Server bewegt seine Schreibzähler nicht, sodass eine Tabelle dort unverändert wirken kann, während sie sich ändert. OneUptime erkennt, dass es ein Replikat ist, lässt die Zähler weg, sagt das an der Datenbank und fällt auf die Größe und die Zeilen der Tabelle zurück. Verbinden Sie, wo möglich, den Primärserver, oder nennen Sie für die wichtigen Tabellen eine [Freshness-Spalte](/docs/data-observability/table-health).

## Speicherpfade

Nicht alles, worauf Sie sich verlassen, liegt in einer Datenbank. Ein Export, der jede Nacht in einem Bucket landet, ist so verspätet oder so kurz wie jede Tabelle. Wählen Sie unter **Speicherpfade** **Pfade bearbeiten** für einen Bucket, den Ihre [Cloud-Verbindung](/docs/telemetry/cloud-accounts) gefunden hat, bei Amazon S3, Google Cloud Storage oder einem Azure-Speicherkonto, und nennen Sie die wichtigen Pfade, einen pro Zeile. Beginnen Sie bei Azure jeden mit dem Namen seines Containers.

Jeder Pfad erscheint dann unter **Tabellen**: Sein neuestes Objekt ist seine letzte Änderung, seine Objekte sind seine Zeilen und deren Größe seine Größe, und es gelten dieselben Warnungen. Es werden nur Namen, Größen und Zeiten gelesen, nie ein Objekt. Ein Pfad mit mehr als 10000 Objekten hat keine genaue Anzahl, Größe oder kein neuestes Objekt und sagt das: Nennen Sie einen engeren.

## Fehlerbehebung

- **Die Datenbank zeigt den Status Datenbank-Agent nicht bereit.** Der Agent kann sie gerade nicht lesen, und die Seite der Datenbank sagt, warum: An ihrem Server ist kein Database Agent verbunden, oder der Agent ist für Data Observability ausgeschaltet (`ONEUPTIME_DATA_OBSERVABILITY=true` schaltet ihn ein), hat sich nicht gemeldet, ist zu alt (führen Sie sein `install.sh` erneut aus) oder läuft an einem Server, der weder PostgreSQL noch MySQL ist.
- **Die Datenbank zeigt den Status Fehlgeschlagen.** Ihre Meldung sagt, warum: ein Host, den OneUptime nicht erreicht, ein abgelehntes Login, ein TLS-Modus, den der Server nicht akzeptiert. Verbinden Sie eine Datenbank innerhalb Ihres Netzwerks über eine Sonde. Bei Snowflake, Databricks, BigQuery, Athena, ClickHouse und Dataverse nennt die Meldung, was gerade gelesen wurde, den Fehlercode und die Fehlermeldung des Dienstes selbst sowie die Anfrage- oder Abfrage-ID, die sein Support zurückverfolgen kann, sofern er eine angibt. **Jetzt erfassen** versucht es sofort erneut, und die Seite zeigt, wie es gelaufen ist.
- **Tabellen zeigen keine letzte Änderung.** Das Login kann die Statistiken der Engine nicht lesen: Gewähren Sie, was der Tab Ihrer Engine auflistet, oder warten Sie, bis sich die Zeilen einer Tabelle zweimal geändert haben.
- **Eine Tabelle fehlt.** Sie liegt in einem Schema, das das Login nicht nutzen kann, oder sie ist an der Datenbank ausgeschlossen. Gewähren Sie `USAGE` auf ihr Schema oder entfernen Sie den Ausschluss.
- **Eine MySQL-Tabelle hat keine Spalten.** Das Login braucht `REFERENCES`, wie oben: Es zeigt die Spalten einer Tabelle, ohne irgendeinen Lesezugriff auf ihre Zeilen zu geben.
- **Eine Dataverse-Umgebung sagt, dass sie die App abgelehnt hat.** Fügen Sie die App der Umgebung als Anwendungsbenutzer hinzu, mit einer Sicherheitsrolle, die die Tabellen lesen darf, wie im Tab Microsoft Dataverse beschrieben.
- **Eine Dataverse-Tabelle wird übersprungen.** Dataverse konnte sie nicht lesen, und **Übersprungene Tabellen** auf der Seite der Datenbank sagt mit den eigenen Worten von Dataverse, warum. Wenn die Sicherheitsrolle der App die Tabelle nicht lesen darf, geben Sie ihr Lesezugriff darauf und wählen Sie dann **Jetzt erfassen**: Jede übersprungene Tabelle wird sofort erneut abgefragt.
- **Eine Dataverse-Tabelle fehlt.** Überwacht werden nur die zentralen Geschäftstabellen und Ihre eigenen benutzerdefinierten Tabellen. Nennen Sie sie in `tables`, mit ihrem logischen Namen.

## Nächste Schritte

:::cards
- [Tabellenzustand](/docs/data-observability/table-health): Was jede Erfassung über jede Tabelle lernt, und die Warnungen, die sie empfiehlt.
- [Prüfungen und Abgleiche](/docs/data-observability/checks): Regeln dafür, was eine Tabelle enthält.
:::
