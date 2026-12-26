# Säkerhetskopior

Säkerhetskopiera en självhostad OneUptime till lagring du äger, enligt ett schema, och återställ den från Admin Dashboard. En säkerhetskopia innehåller PostgreSQL, med dina projekt, monitorer, incidenter, statussidor och användare, och ClickHouse, med dina loggar, spårningar och mätvärden. Säkerhetskopior sparas så många dagar du väljer, äldre tas bort åt dig, och vilken säkerhetskopia som helst kan återställas på plats. Säkerhetskopior ingår i Enterprise Edition.

:::cards
- [Konfigurera säkerhetskopior](#konfigurera-säkerhetskopior): Välj ett mål, testa det och välj ett schema.
- [Mål](#mål): Vad varje rekommenderat mål kräver.
- [Återställ en säkerhetskopia](#återställ-en-säkerhetskopia): Vad som ersätts, och hur nuvarande data hålls säkra.
- [Flytta till en ny server](#flytta-till-en-ny-server): Återställ en installations säkerhetskopior på en annan.
:::

## Så fungerar en säkerhetskopia

```mermaid title="En säkerhetskopia, steg för steg"
flowchart TB
    start["Schemat är dags<br/>eller Säkerhetskopiera nu"] --> check["Kontrollera målet"]
    check --> postgres["Säkerhetskopiera<br/>PostgreSQL"]
    postgres --> clickhouse["Säkerhetskopiera<br/>ClickHouse"]
    clickhouse --> verify["Kontrollera<br/>säkerhetskopian"]
    verify --> retention["Ta bort gamla<br/>säkerhetskopior"]
```

- **Konsekvent.** PostgreSQL dumpas i en enda transaktion, så dumpen är databasen som den var i ett ögonblick, medan OneUptime fortsätter köra. ClickHouse säkerhetskopierar varje tabell som den var när det läste tabellens parts.
- **Direkt till målet.** Utdata från `pg_dump` strömmas till lagringen medan de skrivs, och ClickHouse skriver själv sin säkerhetskopia till lagringen. Inget skrivs till serverns disk, hur stora data än är.
- **Kontrollerad.** Innan en säkerhetskopia räknas måste dumpen i målet ha den storlek som skrevs, `pg_restore` måste kunna läsa tillbaka dumpens innehållsförteckning från målet, och ClickHouses post om sin säkerhetskopia måste finnas där. Det visar att dumpen är ett helt `pg_dump`-arkiv, inte att dess data går att återställa: det visar en [återställningsövning](#återställningsövningar). Dumpens SHA-256 sparas med säkerhetskopian, och en återställning kontrollerar den innan den ersätter något. En säkerhetskopiering som misslyckas eller avbryts tar bort det den skrev, så målet innehåller bara hela säkerhetskopior.
- **Krypterad.** Säkerhetskopior skickas till lagringen över HTTPS, om du inte anger en `http://`-slutpunkt. Amazon S3, Google Cloud Storage, Azure Blob Storage och Cloudflare R2 krypterar allt de lagrar; på annan lagring slår du på bucketens kryptering i vila. Målets inloggningsuppgifter lagras krypterade och visas aldrig igen.
- **En i taget.** En säkerhetskopiering, återställning eller återställningsövning körs i taget på hela installationen. De andra väntar på sin tur: en schemalagd säkerhetskopiering som blir dags medan en annan körs startar när den är klar.
- **Körs igen efter en omstart.** När OneUptime startar om under en schemalagd säkerhetskopiering, som vid en uppgradering, körs säkerhetskopieringen igen 10 minuter senare. Den körs igen en gång: om även den körningen avbryts körs nästa säkerhetskopiering enligt schemat. Det som den avbrutna säkerhetskopieringen skrev tas bort när inget har tillkommit på 6 timmar, eftersom ClickHouse fortfarande kan hålla på att skriva det.
- **Ett mål för varje installation.** En server som körs på en kopia av den här installationens databas, till exempel för att prova en uppgradering, har samma säkerhetskopieringsinställningar: den säkerhetskopierar till samma mål och tar bort gamla säkerhetskopior där. Stäng av dess schemalagda säkerhetskopior, eller ge den ett eget mål.

Varje säkerhetskopia är en egen mapp i målets mapp (`oneuptime/backups/` om du inte väljer en annan), namngiven efter tiden den startade, i UTC:

```text
oneuptime/backups/20261024T020000Z-3f2a9c1b/manifest.json
oneuptime/backups/20261024T020000Z-3f2a9c1b/postgres.dump
oneuptime/backups/20261024T020000Z-3f2a9c1b/clickhouse/
```

`manifest.json` skrivs sist: den anger vad säkerhetskopian innehåller och vilken version av OneUptime som gjorde den.

## Innan du börjar

- **Enterprise Edition**, med en licens som omfattar säkerhetskopior. Säkerhetskopior körs under provperioden och respitperioden. Utan licens görs ingen ny säkerhetskopia, och återställning och borttagning av säkerhetskopior fungerar fortfarande. Se [Enterprise Edition](/docs/self-hosted/enterprise).
- **En huvudadministratör.** Säkerhetskopior konfigureras i Admin Dashboard.
- **En bucket eller container bara för säkerhetskopior**, och inloggningsuppgifter som får läsa, skriva, lista och ta bort i den.
- **Ett mål som även ClickHouse når.** ClickHouse skriver själv sin säkerhetskopia till lagringen, så dess nätverk måste nå lagringen, precis som OneUptimes.
- **För att återställa PostgreSQL, en databasanvändare som får skapa databaser.** En återställning skriver till en ny databas bredvid den aktiva. Den PostgreSQL som följer med OneUptime ansluter som superanvändare, som får det.

## Konfigurera säkerhetskopior

:::steps
### Öppna sidan för säkerhetskopior

Gå till **Inställningar → Säkerhetskopior** i Admin Dashboard och klicka på **Konfigurera säkerhetskopior**.

### Välj var säkerhetskopior ska hamna

Välj ett av de rekommenderade målen. Vad vart och ett kräver står under [Mål](#mål).

### Fyll i anslutningen

Fyll i det som målet kräver. En mapp, en region och de inställningar som de flesta låter vara väntar under **Fler fält**, och **Installationsguide** öppnar målets avsnitt på den här sidan.

### Testa målet

Klicka på **Testa målet**. OneUptime skriver, läser, listar och tar bort en liten testfil, kontrollerar att `pg_dump` kan säkerhetskopiera din PostgreSQL och ber ClickHouse skriva en testsäkerhetskopia av definitionerna av sina tabeller. Inget sparas, och en kontroll som misslyckas anger vad du ska ändra.

### Välj när säkerhetskopior körs

Välj **Hur ofta** och tiden i **Kl. (UTC)**, och för veckovisa säkerhetskopior **Veckodag**. **Spara säkerhetskopior i (dagar)** är 30 om du inte ändrar det. Stäng av **Säkerhetskopiera även ClickHouse** för att bara säkerhetskopiera PostgreSQL.

### Börja säkerhetskopiera

Klicka på **Börja säkerhetskopiera**. Den första säkerhetskopian körs vid nästa schemalagda tid, och **Säkerhetskopiera nu** startar en direkt.
:::

Sidan visar sedan hur det går för säkerhetskopiorna: när den senaste kördes, hur stor den var och hur lång tid den tog, och när nästa körs. En säkerhetskopia som pågår visar steget den är på, och **Visa steg** visar varje steg medan det körs.

## Mål

| Mål | Lagring | Loggar in med |
| --- | --- | --- |
| [Amazon S3](#amazon-s3) | Amazon S3 | En åtkomstnyckel |
| [Cloudflare R2](#cloudflare-r2) | S3-kompatibel lagring | En R2 API-token |
| [Backblaze B2](#backblaze-b2) | S3-kompatibel lagring | En programnyckel |
| [Wasabi](#wasabi) | S3-kompatibel lagring | En åtkomstnyckel |
| [MinIO](#minio) | S3-kompatibel lagring | En åtkomstnyckel |
| [Google Cloud Storage](#google-cloud-storage) | Google Cloud Storage | En HMAC-nyckel |
| [Azure Blob Storage](#azure-blob-storage) | Azure Blob Storage | En SAS-token eller en åtkomstnyckel |
| [Annan S3-kompatibel lagring](#annan-s3-kompatibel-lagring) | S3-kompatibel lagring | En åtkomstnyckel |

En nyckel för Amazon S3 eller annan S3-kompatibel lagring behöver `s3:PutObject`, `s3:GetObject`, `s3:ListBucket`, `s3:DeleteObject` och `s3:AbortMultipartUpload` på mappen, och inget annat:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "s3:ListBucket",
      "Resource": "arn:aws:s3:::my-backups"
    },
    {
      "Effect": "Allow",
      "Action": [
        "s3:PutObject",
        "s3:GetObject",
        "s3:DeleteObject",
        "s3:AbortMultipartUpload"
      ],
      "Resource": "arn:aws:s3:::my-backups/oneuptime/backups/*"
    }
  ]
}
```

### Amazon S3

| Fält | Vad du anger |
| --- | --- |
| **Bucket** | Bucketen som säkerhetskopior skrivs till. Använd den bara för säkerhetskopior. |
| **Region** | Bucketens region. Den börjar på `us-east-1`. |
| **Åtkomstnyckel-ID** | En åtkomstnyckel med behörigheterna ovan. |
| **Hemlig åtkomstnyckel** | Nyckelns hemlighet. |
| **Mapp** | Under **Fler fält**. Lämnas den tom hamnar säkerhetskopior i `oneuptime/backups/`. |

Amazon S3 krypterar varje fil det lagrar, och OneUptime begär det (SSE-S3) för varje fil det skriver.

En bucket med Object Lock och en standardlagringstid fungerar också: med behörigheterna ovan kan OneUptimes nyckel inte ändra eller ta bort en fil innan den tiden har gått ut, så dina säkerhetskopior är säkra även från någon som tar över den här servern. **Spara säkerhetskopior i (dagar)** tar fortfarande bort gamla säkerhetskopior från listan, men i en sådan bucket döljs bara deras filer. Amazon S3 behåller dem, och tar betalt för dem, tills bucketens lagringstid har gått ut och en livscykelregel för bucketen tar bort icke-aktuella versioner. För att få tillbaka en säkerhetskopia tar du bort borttagningsmarkörerna för dess filer i Amazon S3 och väljer sedan **Hitta säkerhetskopior**.

### Cloudflare R2

Ange ditt kontos S3 API-adress som **Endpoint**, `https://<account-id>.r2.cloudflarestorage.com`, från bucketens inställningar i R2. Ange sedan **Bucket**, och **Åtkomstnyckel-ID** och **Hemlig åtkomstnyckel** för en R2 API-token som får läsa och skriva objekt i den. Att läsa tillbaka säkerhetskopior från R2 kostar ingenting.

### Backblaze B2

Ange bucketens S3-slutpunkt, som visas på dess Buckets-sida i Backblaze, till exempel `https://s3.us-west-004.backblazeb2.com`, som **Endpoint**. Ange sedan **Bucket**, och en programnyckels nyckel-ID och nyckel som **Åtkomstnyckel-ID** och **Hemlig åtkomstnyckel**. Regionen läses från slutpunkten.

### Wasabi

Ange tjänste-URL:en för bucketens region, till exempel `https://s3.us-east-1.wasabisys.com`, som **Endpoint**, sedan **Bucket** och en åtkomstnyckel. Regionen läses från slutpunkten.

### MinIO

Ange din MinIO-servers S3 API-adress, till exempel `https://minio.example.com:9000`, som **Endpoint**, sedan **Bucket** och en åtkomstnyckel vars policy får läsa, skriva, lista och ta bort i den. Både OneUptime och ClickHouse måste nå adressen.

### Google Cloud Storage

Ange **Bucket**, och **HMAC-åtkomstnyckel** och **HMAC-hemlighet** för ett tjänstkonto med rollen Storage Object Admin på bucketen. Skapa nyckeln i Cloud Storages inställningar, på fliken Interoperabilitet. OneUptime och ClickHouse når bucketen via Cloud Storages S3-kompatibla API.

### Azure Blob Storage

Ange **Lagringskonto** och **Container**, och välj under **Logga in med** hur inloggningen sker: en **SAS-token** med behörigheterna Läsa, Lägga till, Skapa, Skriva, Ta bort och Lista för containern, eller en **Åtkomstnyckel** för lagringskontot. En SAS-token kan begränsas till containern och är därför det säkrare valet. **Moln** och **Mapp** väntar under **Fler fält**.

### Annan S3-kompatibel lagring

För Ceph, DigitalOcean Spaces, Hetzner Object Storage och all lagring med ett S3 API anger du dess S3-adress som **Endpoint**, sedan **Bucket** och en åtkomstnyckel. **Region**, under **Fler fält**, behövs bara när lagringen kräver en. Lämnas den tom läses den från slutpunkten, annars är den `us-east-1`. När en intern Ceph RGW- eller MinIO-slutpunkt använder ett HTTPS-certifikat signerat av en privat CA anger du `ssl.trustedCaBundle` i Helm eller `TRUSTED_CA_CERTIFICATES_FILE` i Docker Compose så att både OneUptime och ClickHouse automatiskt litar på det utan att inaktivera TLS-verifiering.

## Schema och lagringstid

| Inställning | Vad den gör |
| --- | --- |
| **Hur ofta** | **Varje timme**, **Var 6:e timme**, **Var 12:e timme**, **Varje dag** eller **Varje vecka**. Varje dag passar de flesta installationer. |
| **Kl. (UTC)** | Timmen då säkerhetskopior startar, i UTC, med din egen tid visad bredvid. Var 6:e eller 12:e timme räknas från den: vid `02:00` körs säkerhetskopior var 6:e timme kl. 02:00, 08:00, 14:00 och 20:00. Säkerhetskopior varje timme körs på hel timme. |
| **Veckodag** | Dagen då veckovisa säkerhetskopior körs. |
| **Spara säkerhetskopior i (dagar)** | Från 1 till 3650 dagar. 30 om du inte ändrar det. |
| **Säkerhetskopiera även ClickHouse** | På om du inte stänger av det. PostgreSQL säkerhetskopieras alltid. |
| **Veckovis återställningsövning** | Under **Fler fält**. Av om du inte slår på den. Se [Återställningsövningar](#återställningsövningar). |

Efter varje säkerhetskopia tas de säkerhetskopior bort som startade för mer än **Spara säkerhetskopior i (dagar)** sedan, i målet och från listan, utom den senaste lyckade säkerhetskopian, som sparas hur gammal den än är. Att stänga av säkerhetskopior, eller en licens som löper ut, lämnar dig därför aldrig utan en säkerhetskopia att återställa.

Med schemalagda säkerhetskopior påslagna säkerhetskopierar en uppgradering som har databasmigreringar att köra först PostgreSQL, och säkerhetskopian listas som **Före en uppgradering**: se [Säkerhetskopian som tas före en uppgradering](/docs/installation/upgrading#säkerhetskopian-som-tas-före-en-uppgradering). Den senaste av dem behålls också, oavsett hur gammal den är, tills nästa uppgraderings säkerhetskopia lyckas.

**Stäng av schemalagda säkerhetskopior** i statuskortets meny stoppar schemat. **Säkerhetskopiera nu** fungerar fortfarande, och ingen säkerhetskopia tas bort. **Slå på** startar schemat igen.

## Återställ en säkerhetskopia

:::warning Vad en återställning ersätter
En återställning ersätter nuvarande data med säkerhetskopians. Allt som ändrats sedan säkerhetskopian gjordes går förlorat, om du inte säkerhetskopierar nuvarande data först.
:::

:::steps
### Välj säkerhetskopian

Klicka på **Återställ** i tabellen **Säkerhetskopior** vid säkerhetskopian du vill gå tillbaka till. OneUptime kontrollerar säkerhetskopian först: att dess filer finns i målet och är oförändrade, vilken version av OneUptime som gjorde den och att den här servern kan återställa den.

### Välj vad som ska återställas

Markera **PostgreSQL: projekt, monitorer, incidenter, användare**, **ClickHouse: loggar, spårningar, mätvärden** eller båda. Dialogen visar hur många projekt, användare och monitorer säkerhetskopian innehåller, och hur många det finns nu.

### Håll nuvarande data säkra

**Säkerhetskopiera nuvarande data först** är markerat: återställningen börjar med en säkerhetskopia av de data den ersätter, så att du kan gå tillbaka till dem. Avmarkera det bara om du har en annan kopia, för utan den kan återställningen inte ångras.

### Bekräfta

Skriv `restore` och klicka på **Återställ**.
:::

En återställning körs steg för steg, och sidan visar vart och ett:

| Steg | Vad som händer |
| --- | --- |
| **Kontrollera säkerhetskopian** | Säkerhetskopians filer finns där, och den här installationen kan återställa den. |
| **Säkerhetskopiera nuvarande data** | En säkerhetskopia av nuvarande data, om du inte avmarkerade det. |
| **Återställ PostgreSQL** | Säkerhetskopian återställs till en ny databas bredvid den aktiva och kontrolleras. |
| **Återställ ClickHouse** | Den aktiva telemetrin läggs åt sidan, och säkerhetskopians återställs i dess ställe. |
| **Byt till de återställda data** | Den återställda databasen tar den aktivas namn på ett ögonblick. |
| **Uppdatera de återställda data** | Den här versionens databasmigreringar körs på de återställda data, och steget säger vems säkerhetskopieringsinställningar som behölls. |
| **Städa upp** | Det som lades åt sidan tas bort. |

OneUptime fortsätter köra på nuvarande data fram till bytet, och inget det använder ändras innan dess. En återställning som misslyckas eller avbryts före bytet lämnar allt som det var, och en som misslyckas under bytet lägger tillbaka det den lade åt sidan. Telemetri som kommer in medan ClickHouse återställs lagras inte. Efter att PostgreSQL har återställts kan du bli utloggad: logga in med ett konto som finns i säkerhetskopian.

Säkerhetskopieringsinställningarna finns också i PostgreSQL. När säkerhetskopian gjordes i ett annat mål, till exempel en säkerhetskopia från produktion som återställs på en testinstallation, behåller återställningen den här installationens egna säkerhetskopieringsinställningar: dess mål, autentiseringsuppgifter, schema och lagringstid. En återställning som inte kan behålla dem stänger av schemalagda säkerhetskopior och säger det. En säkerhetskopia som gjordes i den här installationens mål, som vid en flytt till en ny server, tar tillbaka de säkerhetskopieringsinställningar den gjordes med. Autentiseringsuppgifterna är undantaget: återställningen behåller den här installationens, de som just läste säkerhetskopian, så en nyckel som bytts sedan säkerhetskopian gjordes förblir bytt.

:::details Återställningen säger att säkerhetskopian gjordes med en annan ENCRYPTION_SECRET
Inloggningsuppgifterna som OneUptime lagrar, som ett måls nyckel, är krypterade med `ENCRYPTION_SECRET`. Ange den `ENCRYPTION_SECRET` som säkerhetskopian gjordes med innan du återställer, annars kan de inloggningsuppgifterna inte läsas efteråt, inloggningar med lösenord misslyckas och OneUptime kanske inte startar igen förrän du gör det. Kryssa i rutan som säger det i återställningsdialogen för att ändå återställa den.
:::

## Återställningsövningar

En säkerhetskopia som har skrivits är ännu inte en säkerhetskopia som går att återställa. Slå på **Veckovis återställningsövning**, under **Fler fält** där du väljer när säkerhetskopior körs, så återställer OneUptime en gång i veckan den senaste lyckade säkerhetskopian, som en återställning skulle göra, men till tillfälliga databaser bredvid de aktiva. Inget som OneUptime använder ändras, och de tillfälliga databaserna tas bort oavsett om övningen lyckas eller misslyckas.

| Steg | Vad som händer |
| --- | --- |
| **Kontrollera säkerhetskopian** | Den senaste lyckade säkerhetskopian finns i målet, oförändrad, och den här installationen kan återställa den. |
| **Återställ PostgreSQL** | Dumpen återställs till en tillfällig databas, dess SHA-256 kontrolleras, och dess projekt, användare, monitorer och statussidor räknas och jämförs med säkerhetskopians. |
| **Återställ ClickHouse** | Telemetrin återställs till en tillfällig databas, och dess tabeller och rader räknas. |
| **Städa upp** | De tillfälliga databaserna tas bort. |

Övningen körs vid säkerhetskopiornas tid på deras **Veckodag**, söndag om du inte har ställt in veckovisa säkerhetskopior på en annan dag. Den väntar på säkerhetskopian som körs då, så den återställer den säkerhetskopian. Sidan Säkerhetskopior visar när övningen körs, bredvid schemat.

En övning behöver utrymme för en andra kopia av data. PostgreSQL:s tillfälliga databas tar lika mycket disk på PostgreSQL-servern som databasen gör. ClickHouse återställs bara när dess disk har ungefär 1,25 gånger säkerhetskopians storlek ledigt. Annars säger steget varför, och övningen återställer och kontrollerar bara PostgreSQL.

Statuskortet visar hur den senaste övningen gick, **Återställningsövningar** listar varje övning, och **Visa steg** visar vad varje steg fann. En övning som misslyckas skickas med e-post till varje huvudadministratör. Serverkonfiguration, i administratörspanelen, visar när en övning senast lyckades och hur lång tid återställningen tog. När övningar är påslagna och ingen har lyckats på 30 dagar säger den att säkerhetskopiorna inte är bevisat återställningsbara, och OneUptime-hälsa varnar.

En övning kräver en licens som omfattar säkerhetskopior, precis som en ny säkerhetskopia. När OneUptime startar om under en övning tas dess tillfälliga databaser bort, och nästa övning körs en vecka senare. En sådan övning säger att den inte kunde köras, precis som en som inte hittade någon säkerhetskopia att återställa eller inte kunde skapa sin tillfälliga databas: den säger ingenting om säkerhetskopian, och Serverkonfiguration räknar den inte som en misslyckad återställning.

## Flytta till en ny server

:::steps
### Ange ENCRYPTION_SECRET först

Innan den nya servern startar för första gången ger du den den gamla installationens `ENCRYPTION_SECRET` och dess andra nycklar: i `config.env` med Docker Compose, i diagrammets värden med Kubernetes, som [Flytta OneUptime](/docs/installation/move) beskriver. En säkerhetskopia kan återställas på båda, så det här flyttar också en installation från Docker Compose till Helm-diagrammet. Utan den gamla `ENCRYPTION_SECRET` kan inloggningsuppgifterna i säkerhetskopian inte läsas, inloggningar med lösenord misslyckas och OneUptime kanske inte startar på de återställda data.

### Installera OneUptime på den nya servern

Installera Enterprise Edition, i den version som gjorde säkerhetskopiorna eller en nyare.

### Konfigurera samma mål

Konfigurera under **Inställningar → Säkerhetskopior** målet där dina säkerhetskopior finns. Sidan hittar säkerhetskopiorna som redan finns där och listar dem, redo att återställas. **Hitta säkerhetskopior** i statuskortets meny söker igen.

### Återställ den senaste säkerhetskopian

Återställ den som ovan. En säkerhetskopia som en äldre version av OneUptime gjorde uppdateras till den här versionen. En säkerhetskopia som en nyare version gjorde kan återställas när du har uppdaterat.
:::

## När en säkerhetskopiering misslyckas

Statuskortet säger **Den senaste säkerhetskopieringen misslyckades**, med felet, och **Visa steg** visar steget där den stannade och varför. Varje huvudadministratör får också ett e-postmeddelande, högst en gång var 12:e timme medan säkerhetskopieringarna fortsätter att misslyckas. En misslyckad återställning eller återställningsövning skickas alltid med e-post.

## Felsökning

:::details ClickHouse når inte målet
ClickHouse ansluter själv till lagringen. Låt dess nätverk nå målets adress, precis som OneUptimes, och testa sedan målet igen.
:::

:::details pg_dump saknas eller är för gammal
Enterprise-avbildningen innehåller `pg_dump` och `pg_restore` 16, 17 och 18, som säkerhetskopierar PostgreSQL 18 och alla tidigare versioner. På en annan avbildning installerar du PostgreSQL-klientverktygen eller sätter `BACKUP_POSTGRES_BIN_DIR` till katalogen som innehåller dem. `pg_dump` måste vara minst lika ny som din PostgreSQL-server.
:::

:::details Återställning av PostgreSQL kräver en ändring
En återställning, och en återställningsövning, skapar en databas, vilket OneUptimes databasanvändare måste få göra. Kör det här i PostgreSQL som superanvändare, med ditt `DATABASE_USERNAME` i stället för `oneuptime`, och återställ sedan igen:

```sql
ALTER USER oneuptime CREATEDB;
```
:::

:::details En säkerhetskopia finns i ett tidigare mål
När du har bytt mål finns säkerhetskopiorna som gjordes i det gamla kvar i listan, markerade med **I ett tidigare mål**. Konfigurera det målet igen för att återställa en av dem, eller ta bort den från listan: dess filer stannar där de är.
:::

## Nästa steg

:::cards
- [Enterprise Edition](/docs/self-hosted/enterprise): Licenser, och vad Enterprise Edition lägger till.
- [Uppgradering](/docs/installation/upgrading): Säkerhetskopiera före varje uppgradering.
- [Docker Compose](/docs/installation/docker-compose): Kör OneUptime på en server.
- [Katastrofåterställning](/docs/installation/disaster-recovery): Vad varje säkerhetskopia kan förlora, och hur du övar en återställning.
:::
