# Katastrofåterställning

Vad du förlorar med en disk, en volym eller en hel server, hur mycket data varje sätt att säkerhetskopiera kan förlora, hur lång tid en återställning tar och hur du kontrollerar att dina säkerhetskopior går att återställa innan du behöver dem. Kommandona är de i OneUptime 18.4, dess skript och dess Helm-diagram.

:::cards
- [Vad varje volym innehåller](#vad-varje-volym-innehåller): Vad det kostar att förlora den, hur du återställer och om OneUptime säger till.
- [Hur mycket en säkerhetskopia kan förlora](#hur-mycket-en-säkerhetskopia-kan-förlora): Återställningspunkten och en ungefärlig återställningstid för varje sätt att säkerhetskopiera.
- [Öva en återställning](#öva-en-återställning): Återställ en säkerhetskopia där den inte ersätter något, kontrollera den och ta tid på den.
- [Förvara de här utanför servern](#förvara-de-här-utanför-servern): Säkerhetskopiorna, nycklarna och licensen.
- [När du ska slå på VALKEY_APPEND_ONLY](#när-du-ska-slå-på-valkey_append_only): Sällan, och bara där en Valkey körs. En omstart av den förlorar inget köat arbete.
:::

## Vad varje volym innehåller

OneUptime har sina data i två datalager. PostgreSQL innehåller allt du har konfigurerat: förlorar du det utan säkerhetskopia börjar du om från ingenting. ClickHouse innehåller telemetrin, som OneUptime kan köra utan. Där även en Valkey körs, som på Kubernetes, innehåller den cachar, räknare och lås, som OneUptime skapar på nytt.

### Volymer med Docker Compose

Docker Compose har varje datalager i en Docker-volym som är namngiven efter projektet: `oneuptime_` och volymens namn, om du inte har ändrat `COMPOSE_PROJECT_NAME`. `docker volume ls` listar dem.

| Volym | Vad den innehåller | Vad det kostar att förlora den | Hur du återställer | Säger OneUptime till? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | Allt du har konfigurerat: projekt, monitorer, incidenter, jourpolicyer, statussidor, användare, uppladdade filer och serverns egna inställningar. | Allt. OneUptime startar om som en ny server, utan konton. | Återställ den senaste säkerhetskopian med `npm run restore` (se [Säkerhetskopiera och återställ](/docs/installation/docker-compose#säkerhetskopiera-och-återställ)), eller Enterprise Editions säkerhetskopia (se [Återställ en säkerhetskopia](/docs/installation/backups#återställ-en-säkerhetskopia)). | Nej: OneUptime visar sin registreringssida, som en ny server gör. **OneUptime-hälsa** listar **PostgreSQL** (`postgres`) medan PostgreSQL inte svarar. |
| `oneuptime_postgres-17` | PostgreSQL 17:s data, när `npm run upgrade-postgres` har flyttat dit allt som `oneuptime_postgres` innehöll: `config.env` säger då `POSTGRES_VOLUME=postgres-17`. | Allt, som en förlust av `oneuptime_postgres` skulle ha kostat före flytten. Tills du tar bort `oneuptime_postgres` behåller den data från före flytten, utan det som har skrivits sedan dess. | Återställ den senaste säkerhetskopian med `npm run restore`, som för `oneuptime_postgres`. | Nej, som för `oneuptime_postgres`. |
| `oneuptime_clickhouse` | Loggar, mätvärden, spårningar, undantag och monitorloggar, och ClickHouse Keepers uppgifter om tabellerna, som ClickHouse behöver för att skriva till dem. | Telemetrihistoriken. OneUptime skapar tomma tabeller när det startar och behåller ny telemetri från och med då. | Återställ en säkerhetskopia av ClickHouse (se [Återställ ClickHouse på den nya servern](/docs/installation/move#återställ-clickhouse-på-den-nya-servern)), eller börja med tomma tabeller. | Nej. Medan ClickHouse inte svarar: **ClickHouse** (`clickhouse`). När dess disk blir full: **ClickHouse-disk** (`clickhouse-disk`). |
| `oneuptime_valkey` | Ingenting, om inte en Valkey körs, med `ha` i `COMPOSE_PROFILES`, och `VALKEY_APPEND_ONLY=yes`: då OneUptimes cache. | Högst räknare som dem för hastighetsgränserna: jobben som väntar på att köras, och allt annat som inte får gå förlorat, finns i PostgreSQL. | Ingenting att återställa. OneUptime fyller sin cache igen. | Nej. Medan Valkey inte svarar: **Valkey** (`valkey`). När det inte kan skriva till volymen: **Valkey-persistens** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | ClamAVs signaturer för skadlig kod, när `COMPOSE_PROFILES=clamav` kör det. | En ny nedladdning av signaturerna. Uppladdningar nekas tills ClamAV svarar. | Inget att återställa: ClamAV laddar ned dem när det startar. | Nej. |
| `oneuptime_sip-voice-gateway-voices` | Piper-rösterna som lagts i den för SIP Voice Gateway, när `COMPOSE_PROFILES=sip-voice-gateway` kör det. | De rösterna. Gatewayen läser upp sina samtal med eSpeak-NG, som dess image innehåller, tills de läggs i den igen. | Lägg Piper-filerna `.onnx` och deras `.onnx.json`-filer i den igen (se [Air-gapped SMS och samtal](/docs/self-hosted/air-gapped-sms-and-calls)). | Nej. |
| `oneuptime_telemetry-wal` | Loggarna, mätvärdena och spåren som appen har tagit emot men ännu inte skrivit till ClickHouse, varje app-containers i en egen mapp. Den är tom utom när ClickHouse är borta eller upptaget. | Den telemetrin, trots att avsändarna fick besked om att den togs emot. Medan ClickHouse svarar, ingenting: appen skriver det den tar emot till ClickHouse inom några sekunder. | Inget att återställa: Docker skapar volymen på nytt vid nästa `npm start`. En container som startar skriver till ClickHouse det som containrarna som stannade lämnade i den. | Nej. Medan ClickHouse inte svarar: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | Nyckeln som `probe-1` och `browser-runner` känner igen varandra på, skapad på nytt vid varje start. | Ingenting. | Inget att återställa. | Nej. |

Utan Valkey håller `app` i sitt eget minne det som Valkey skulle hålla. Den skriver det till PostgreSQL när den stannar, så inget går förlorat när du startar om eller uppdaterar OneUptime. Om den dödas eller dess server slutar fungera larmas ändå alla som den skulle till att larma: bara de sista sekunderna av några få räkningar går förlorade, och den som höll på att logga in just då börjar om. Ger du OneUptime en Valkey senare, eller stänger du av den igen, följer det som har räknats med, och det som inte får gå förlorat blir kvar i PostgreSQL.

Två saker i mappen `oneuptime` är lika viktiga:

- **`config.env`** innehåller `ENCRYPTION_SECRET` och de andra nycklarna, om inte OneUptime läser någon från en fil, till exempel den som `ENCRYPTION_SECRET_FILE` anger: den filen är lika viktig. OneUptime startar inte på en databas som krypterats med en annan `ENCRYPTION_SECRET`, och dess logg och `npm run doctor` säger varför. På en databas från tiden innan OneUptime kontrollerade sin nyckel startar det, de inloggningsuppgifter det lagrar läses som tomma, inloggningar med lösenord misslyckas och **OneUptime-hälsa** listar **Krypteringshemlighet** (`encryption-secret-mismatch`). Se [Hemligheter](/docs/self-hosted/secrets).
- **`Backups`** innehåller säkerhetskopiorna som `npm run backup` gör. En disk som går sönder tar dem med sig, om de inte har kopierats från servern.

### Volymer med Kubernetes

Diagrammet har varje datalager på en PersistentVolumeClaim, där `<release>` är namnet på din release. `kubectl get pvc -n <namespace>` listar dem.

| Volym | Vad den innehåller | Vad det kostar att förlora den | Hur du återställer | Säger OneUptime till? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | Den inbyggda PostgreSQL: allt du har konfigurerat, som med Docker Compose. | Allt. OneUptime startar om som en ny server, utan konton. | Återställ den senaste säkerhetskopian: ditt molns ögonblicksbild av volymen, en dump (se [Återställ den inbyggda PostgreSQL från en dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)), eller Enterprise Editions säkerhetskopia (se [Återställ en säkerhetskopia](/docs/installation/backups#återställ-en-säkerhetskopia)). | Nej, som med Docker Compose. Medan PostgreSQL inte svarar: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | Den inbyggda ClickHouse: telemetrin och dess Keepers uppgifter om tabellerna. | Telemetrihistoriken. | Återställ en säkerhetskopia av ClickHouse: Enterprise Editions, eller ClickHouses egen (se [Återställ ClickHouse på Kubernetes](/docs/installation/move#återställ-clickhouse-på-kubernetes)). Eller börja med tomma tabeller, som migrate-jobbet skapar vid nästa `helm upgrade`. | Nej. Medan ClickHouse inte svarar: **ClickHouse** (`clickhouse`). När dess disk blir full: **ClickHouse-disk** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | Endast med `valkey.master.persistence.enabled`: OneUptimes cache. | Högst räknare som dem för hastighetsgränserna: jobben som väntar på att köras, och allt annat som inte får gå förlorat, finns i PostgreSQL. | Inget att återställa. | Nej. Medan den inte svarar: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | Med CloudNativePG: en kopia av PostgreSQL för varje instans. | En: inget, eftersom de andra innehåller samma data. Förlorar du den primära instansens volym kan de senaste skrivningarna som standby-instanserna inte hade tagit emot än gå förlorade. Alla: allt. | En: CloudNativePG bygger upp instansen igen från de andra. Alla: återställ en volymögonblicksbild (se [Återställ CloudNativePG-klustret från en volymögonblicksbild](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)). | Nej. Medan PostgreSQL inte svarar: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, en för varje ClickHouse-replik | Med Altinity-operatorn: en kopia av telemetrin för varje replik. | En: inget, så länge den andra repliken innehåller samma data. Alla: telemetrihistoriken. | En: när repliken körs på en ny volym kontrollerar du att den har kommit ikapp under **OneUptime-hälsa > ClickHouse**. Alla: som för den inbyggda ClickHouse. | **OneUptime-hälsa > ClickHouse** listar en replik som ligger efter eller saknas (Enterprise Edition). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | Med Altinity-operatorn: ClickHouse Keeper, som håller uppgifterna om de replikerade tabellerna. | En: inget, eftersom de två andra fortfarande är överens. Fler än en: ClickHouses tabeller kan bli skrivskyddade, och ny telemetri sparas inte. | En: den nya kommer ikapp från de två andra. Fler än en: när Keeper körs kör du [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) på varje tabell som är skrivskyddad. | **OneUptime-hälsa > ClickHouse** visar de skrivskyddade replikerna och anslutningen till Keeper (Enterprise Edition). |

Nycklarna ligger inte på en volym: diagrammet har dem i Secret-objektet `<release>-secrets`, om du inte anger dem i dina värden. `helm uninstall` lämnar det Secret-objektet och volymerna kvar, och att ta bort namnrymden tar bort båda. Spara en kopia av nycklarna utanför klustret: se [Spara dina nycklar](/docs/installation/kubernetes#spara-dina-nycklar).

Inte heller telemetrin som poddarna för appen och ingest har tagit emot men ännu inte skrivit till ClickHouse finns på någon volym: en Deployments poddar behåller ingen disk. När en podd stoppas medan ClickHouse är borta lämnar den över de raderna till en annan podd i samma Deployment, som behåller dem i sin egen logg och skriver dem till ClickHouse så snart den kan. En podd som stoppas när ingen annan körs, eller som stoppas innan den är klar, förlorar dem.

## Hur mycket en säkerhetskopia kan förlora

En återställning tar tillbaka ögonblicket då dess säkerhetskopia togs, och förlorar det som skrevs efter det: tiden mellan två säkerhetskopior är hur mycket du kan förlora, din återställningspunkt. Hur lång tid en återställning tar, din återställningstid, beror på storleken på data och på dina diskar.

| Hur du säkerhetskopierar | Återställningspunkt: vad en återställning kan förlora | Återställningstid, ungefärlig |
| --- | --- | --- |
| `npm run backup`, varje natt (Docker Compose) | Upp till ett dygn: det körs kl. 03:00, den här serverns tid (`BACKUP_AT`). Bara PostgreSQL, om du inte också säkerhetskopierar ClickHouse. När servern går förlorad finns bara de säkerhetskopior kvar som har kopierats från den. | Kopieringen tillbaka, återställningen av PostgreSQL (nedan) och några minuter för att stoppa OneUptime och starta det igen. |
| Enterprise Editions säkerhetskopior | Upp till tiden mellan två säkerhetskopior, från en timme till en vecka (**Hur ofta**), plus tiden som en säkerhetskopiering tar. | Nedladdningen av säkerhetskopian från din lagring, återställningen av PostgreSQL (nedan) och återställningen av ClickHouse, som kopierar tillbaka sin säkerhetskopia. |
| CloudNativePG:s volymögonblicksbilder (Kubernetes) | Upp till tiden mellan två ögonblicksbilder: ett dygn med schemat i [Säkerhetskopiera dina data](/docs/installation/kubernetes#säkerhetskopiera-dina-data). Bara PostgreSQL. | Oftast minuter, oavsett storlek: det nya klustrets volym skapas från ögonblicksbilden. |
| Ditt molns ögonblicksbilder av volymerna | Upp till tiden mellan två ögonblicksbilder. | Oftast minuter, oavsett storlek: varje volym skapas från sin ögonblicksbild. |
| En dump av diagrammets inbyggda PostgreSQL, tagen för hand | Allt sedan du senast tog en. | Kopieringen tillbaka, återställningen av PostgreSQL (nedan) och tiden för att stoppa OneUptime och starta det igen. |

Som jämförelse, med `pg_restore` i ett jobb, som `npm run restore` kör det, på en belastad molnserver med SSD-lagring och PostgreSQL 15: OneUptimes 1 200 tabeller och deras 4 900 index, utan rader, tog en och en halv minut, och en tabell på 2,5 GB med tre index, en dump på 370 MB, tog en minut. Räkna alltså med några minuter, och ungefär en halv minut till för varje GB databas. Tabeller med många index, och långsammare diskar, tar längre tid. I vissa moln läses en volym som skapats från en ögonblicksbild långsamt i början, tills dess data har hämtats från ögonblicksbilden. Dina egna siffror får du från en övning: se [Öva en återställning](#öva-en-återställning).

### Ingen återställning till en given tidpunkt

Ingen utgåva av OneUptime har återställning till en given tidpunkt (point-in-time recovery). Varje sätt ovan tar tillbaka ögonblicket då dess säkerhetskopia eller ögonblicksbild togs, aldrig ett ögonblick mellan två. För att återställa PostgreSQL till ett valfritt ögonblick måste dess write-ahead-logg arkiveras medan den skrivs, vilket OneUptime inte konfigurerar:

- **En egen PostgreSQL**, med [pgBackRest](https://pgbackrest.org) eller [WAL-G](https://github.com/wal-g/wal-g) som arkiverar dess write-ahead-logg till lagring utanför dess server.
- **En hanterad PostgreSQL**, till exempel Amazon RDS, Google Cloud SQL eller Azure Database for PostgreSQL, som behåller återställning till en given tidpunkt i så många dagar som du väljer. Se [Till en hanterad PostgreSQL](/docs/installation/move#till-en-hanterad-postgresql).
- **CloudNativePG med [Barman Cloud-pluginet](https://cloudnative-pg.io/plugin-barman-cloud/)**, som arkiverar write-ahead-loggen till objektlagring. Diagrammet konfigurerar det inte.

ClickHouse har inte heller återställning till en given tidpunkt: en säkerhetskopia av ClickHouse är ögonblicket då den togs.

### PostgreSQL och ClickHouse säkerhetskopieras vid olika ögonblick

`npm run backup` och Enterprise Edition säkerhetskopierar PostgreSQL först, och sedan ClickHouse. Säkerhetskopian av PostgreSQL är ögonblicket då dess dump startade. Säkerhetskopieringen av ClickHouse startar när dumpen är klar, och är varje tabell som den var när ClickHouse läste den. ClickHouse innehåller alltså lite mer: telemetrin och monitorloggarna från de minuter som dumpen tog: en halv minut för tabellen på 2,5 GB ovan. Ögonblicksbilder av två volymer ligger lika långt isär som ögonblicken då de togs, om inte din lagring tar dem tillsammans. Docker Compose har oftast båda volymerna på en disk, och en ögonblicksbild av den disken tar båda vid samma ögonblick.

Återställda tillsammans fungerar de två fortfarande ihop: telemetrin från de minuterna kan nämna monitorer, incidenter eller tjänster som den återställda PostgreSQL inte har. Återställer du bara PostgreSQL behåller ClickHouse telemetrin som skrivits sedan säkerhetskopian, för monitorer och tjänster som kanske inte längre finns.

## Öva en återställning

Innan en säkerhetskopia har återställts vet du inte om den går att återställa. Återställ en där den inte ersätter något, kontrollera vad den innehåller och ta tid på den: den tiden är det mesta av din återställningstid. Gör det när dina säkerhetskopior väl körs, efter varje uppgradering till en ny huvudversion och med några månaders mellanrum.

### Öva med Docker Compose

`npm run restore` återställer till en databas med ett annat namn medan OneUptime fortsätter att köra på sin egen. Kör det utan `--with-clickhouse`, som skulle ersätta ClickHouses tabeller. Mellan övningarna återställer `npm run backup -- --verify`, eller `BACKUP_VERIFY=weekly` i `config.env`, dumpen till en tillfällig PostgreSQL och säger om den går att återställa: se [Kontrollera att en säkerhetskopia går att återställa](/docs/installation/docker-compose#kontrollera-att-en-säkerhetskopia-går-att-återställa).

:::steps
#### Peka återställningen mot en tillfällig databas

Sätt `DATABASE_RESTORE_NAME` i `config.env` till en databas som inte finns:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### Återställ den senaste säkerhetskopian till den

```bash
time npm run restore
```

Kontrollera, innan det ber dig bekräfta, att det anger `oneuptimedb_rehearsal` som måldatabas. Det kontrollerar att `ENCRYPTION_SECRET` i `config.env` är nyckeln som säkerhetskopian gjordes med (när `ENCRYPTION_SECRET_FILE` är angiven kan det inte det, och säger det), återställer säkerhetskopian till `oneuptimedb_rehearsal` och låter OneUptime fortsätta köra. För att öva med kopian som lämnade servern lägger du den först i mappen `Backups` och anger den: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### Kontrollera vad den tillfälliga databasen innehåller

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

Antalen är de från dagen då säkerhetskopian gjordes.

#### Ta bort den tillfälliga databasen

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

Sätt sedan tillbaka `DATABASE_RESTORE_NAME` i `config.env` till `oneuptimedb`, eller till ditt `DATABASE_NAME` om du har ändrat det.
:::

En gång om året övar du förlusten av hela servern: följ [Från Docker Compose till Docker Compose](/docs/installation/move#från-docker-compose-till-docker-compose) på en annan server, med bara det du förvarar utanför servern.

### Öva med Enterprise Editions säkerhetskopior

Öva på en testinstallation, aldrig i produktion: en återställning ersätter data i installationen som den körs på. Testinstallationen återställer säkerhetskopian från egen lagring, så den behåller sina egna säkerhetskopieringsinställningar och säkerhetskopierar aldrig till din lagring för produktion. Mellan övningarna återställer den veckovisa [återställningsövningen](/docs/installation/backups#återställningsövningar) den senaste säkerhetskopian till tillfälliga databaser bredvid de aktiva, och Serverkonfiguration visar när en senast lyckades.

:::steps
#### Kopiera en säkerhetskopia till egen lagring

Välj en säkerhetskopia i produktion, till exempel den senaste under **Inställningar → Säkerhetskopior**, och kopiera dess mapp, `oneuptime/backups/<backup>/` med allt i den, från ditt mål till en bucket eller container som inte används till något annat, under samma sökväg. Testinstallationen läser och skriver sedan där, aldrig bland dina säkerhetskopior från produktion.

#### Installera en testinstallation av OneUptime

Installera Enterprise Edition på en annan server eller ett annat kluster, i den version som gjorde säkerhetskopian eller en nyare, med produktionens `ENCRYPTION_SECRET` (se [Flytta OneUptime](/docs/installation/move)). En återställning kräver ingen licens, så en ny installation kan återställa under sin provperiod.

#### Återställ säkerhetskopian på testinstallationen

Under **Inställningar → Säkerhetskopior** på testinstallationen konfigurerar du dess egen bucket som mål. Säkerhetskopian listas där: återställ den som [Återställ en säkerhetskopia](/docs/installation/backups#återställ-en-säkerhetskopia) beskriver, och notera hur lång tid det tar.

#### Kontrollera testinstallationen och ta sedan bort den

Logga in med ett konto från produktion, hitta dina monitorer och öppna **OneUptime-hälsa**: den listar inte fyndet **Krypteringshemlighet**. Återställningen behöll testinstallationens egna säkerhetskopieringsinställningar, så den säkerhetskopierade aldrig till din lagring för produktion. Avinstallera den och ta bort dess bucket.
:::

### Öva med Kubernetes

- **Den inbyggda PostgreSQL:** återställ en dump till en ny databas bredvid OneUptimes, som fortsätter att köra: kör steg 2 och 3 i [Återställ den inbyggda PostgreSQL från en dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump), kontrollera raderna och ta sedan bort den nya databasen.
- **CloudNativePG:** återställ en volymögonblicksbild till ett eget kluster, bredvid OneUptimes: kör steg 1 och 2 i [Återställ CloudNativePG-klustret från en volymögonblicksbild](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot), jämför dess data med OneUptimes och ta sedan bort det klustret: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## Förvara de här utanför servern

En kopia på serverns egen disk går förlorad med den disken. Förvara de här någon annanstans, till exempel i en annan region eller ett annat molnkonto:

- **Säkerhetskopiorna.** Med Docker Compose kopierar `BACKUP_OFFSITE_DESTINATION` var och en från servern: se [Kopiera säkerhetskopiorna från servern](/docs/installation/docker-compose#kopiera-säkerhetskopiorna-från-servern). Enterprise Edition skriver sina säkerhetskopior till lagring som du väljer: välj lagring som inte finns på samma server eller kluster. Förvara ditt molns ögonblicksbilder i en annan region eller ett annat konto där ditt moln tillåter det.
- **Nycklarna.** Med Docker Compose är det `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` kopierar den bredvid varje säkerhetskopia, krypterad med en lösenfras som du förvarar på annat håll, till exempel i en lösenordshanterare. En nyckel som OneUptime läser från en fil (se [Läs hemligheter från filer](/docs/self-hosted/hardening#läs-hemligheter-från-filer)) finns inte i den kopian: förvara även filen. Med Kubernetes är det dina värden och Secret-objektet `<release>-secrets`: se [Kopiera värdena och nycklarna](/docs/installation/move#kopiera-värdena-och-nycklarna). Utan `ENCRYPTION_SECRET` startar OneUptime inte på en återställd databas.
- **Målet för säkerhetskopiorna.** I Enterprise Edition är det bucketen, dess region eller slutpunkt och en nyckel som får läsa den. OneUptime lagrar dem i databasen som säkerhetskopiorna återställer, så en ny installation behöver få dem från något annat ställe för att hitta säkerhetskopiorna.
- **Licensen.** Spara din licensnyckel: en återställd databas tar med sig sin licens tillbaka, och en ny, tom databas behöver nyckeln för att kunna aktiveras. En offline-licenstoken fungerar bara på installationen som den utfärdades för. Se [Licensiering](/docs/self-hosted/enterprise#licensiering).

### Kontinuitet för offlinelicenser i Enterprise vid katastrofåterställning

En Enterprise-installations `instanceId` finns i PostgreSQL (`GlobalConfig`), och varje signerad offline-licenstoken är bunden till det `instanceId`:

- Kall återställning (säkerhetskopia eller ögonblicksbild av PostgreSQL): när PostgreSQL återställs på en ersättningsserver eller ett ersättningskluster återställs det ursprungliga `instanceId`. Produktionens offline-licenstoken (vare sig den återställs i PostgreSQL eller monteras via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) gäller fortfarande direkt efter återställningen.
- Varm standby (separat, tom PostgreSQL-databas): en standby som initieras från grunden genererar ett annat `instanceId`. Ge en varm standby en egen offline-token om den körs före failover, eller låt den använda en replikerad/återställd kopia av produktionens PostgreSQL, så att den ärver produktionens `instanceId` när den tar över.
- Se [Deklarativ offlinelicensiering med GitOps](/docs/self-hosted/enterprise#deklarativ-offlinelicensiering-med-gitops) för rotation av Secret-objekt i Kubernetes och token för icke-produktionsmiljöer.

## När du ska slå på VALKEY_APPEND_ONLY

Sällan, och bara där en Valkey körs: på Kubernetes, eller på Docker Compose med `ha` i `COMPOSE_PROFILES`. Utan en gör inställningen ingenting. Valkey innehåller OneUptimes cache samt kortlivade räknare och lås. Som den levereras sparar den ingenting på disk, så en omstart av den, genom en omstart av servern, en uppdatering av dess avbildning eller en krasch, tömmer den, och OneUptime fyller den igen efter hand. Jobben som väntar på att köras finns i PostgreSQL, så inget går förlorat.

Slå på det för att behålla räknarna, till exempel de för hastighetsgränserna, över en omstart. Med Docker Compose anger du det i `config.env` och kör sedan `npm start`:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

Valkey skriver då en append-only-fil till sin volym, högst en sekund efter, som tar diskutrymme upp till ungefär `VALKEY_MAX_MEMORY`, och minne för kopian den gör när den skriver om filen. På Kubernetes gör `valkey.master.persistence.enabled: true` samma sak.

**OneUptime-hälsa** listar **Valkey-persistens** (`valkey-persistence-failed`) när Valkey inte kan skriva sin fil.

## Nästa steg

:::cards
- [Säkerhetskopiera och återställ](/docs/installation/docker-compose#säkerhetskopiera-och-återställ): `npm run backup` och `npm run restore` med Docker Compose.
- [Säkerhetskopior](/docs/installation/backups): Enterprise Editions säkerhetskopior, enligt ett schema, till lagring som du äger.
- [Flytta OneUptime](/docs/installation/move): Återställ en installation på en ny server eller ett nytt kluster.
:::
