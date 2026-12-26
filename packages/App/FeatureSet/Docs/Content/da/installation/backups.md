# Sikkerhedskopier

Sikkerhedskopiér en selvhostet OneUptime til lager, du selv ejer, efter en tidsplan, og gendan den fra Admin Dashboard. En sikkerhedskopi rummer PostgreSQL med dine projekter, monitorer, hændelser, statussider og brugere, og ClickHouse med dine logs, traces og metrics. Sikkerhedskopier gemmes så mange dage, du vælger, ældre slettes for dig, og enhver sikkerhedskopi kan gendannes på stedet. Sikkerhedskopier er en del af Enterprise Edition.

:::cards
- [Opsæt sikkerhedskopier](#opsæt-sikkerhedskopier): Vælg en destination, test den, og vælg en tidsplan.
- [Destinationer](#destinationer): Hvad hver anbefalet destination beder om.
- [Gendan en sikkerhedskopi](#gendan-en-sikkerhedskopi): Hvad der erstattes, og hvordan de aktuelle data holdes sikre.
- [Flyt til en ny server](#flyt-til-en-ny-server): Gendan én installations sikkerhedskopier på en anden.
:::

## Sådan virker en sikkerhedskopi

```mermaid title="Én sikkerhedskopi, trin for trin"
flowchart TB
    start["Tidsplanen er nået<br/>eller Sikkerhedskopiér nu"] --> check["Kontrollér destinationen"]
    check --> postgres["Sikkerhedskopiér<br/>PostgreSQL"]
    postgres --> clickhouse["Sikkerhedskopiér<br/>ClickHouse"]
    clickhouse --> verify["Kontrollér<br/>sikkerhedskopien"]
    verify --> retention["Slet gamle<br/>sikkerhedskopier"]
```

- **Konsistent.** PostgreSQL dumpes i én transaktion, så dumpet er databasen, som den var i ét øjeblik, mens OneUptime kører videre. ClickHouse sikkerhedskopierer hver tabel, som den var, da det læste tabellens parts.
- **Direkte til destinationen.** Outputtet fra `pg_dump` streames til lageret, mens det skrives, og ClickHouse skriver selv sin sikkerhedskopi til lageret. Intet skrives til serverens disk, uanset hvor store dataene er.
- **Kontrolleret.** Før en sikkerhedskopi tæller, skal dumpet på destinationen have den størrelse, der blev skrevet, `pg_restore` skal kunne læse dumpets indholdsfortegnelse tilbage fra destinationen, og ClickHouses registrering af sin sikkerhedskopi skal være der. Det viser, at dumpet er et helt `pg_dump`-arkiv, ikke at dets data kan gendannes: det viser en [gendannelsesøvelse](#gendannelsesøvelser). Dumpets SHA-256 gemmes sammen med sikkerhedskopien, og en gendannelse tjekker den, før den erstatter noget. En sikkerhedskopi, der fejler eller annulleres, sletter det, den har skrevet, så destinationen kun rummer hele sikkerhedskopier.
- **Krypteret.** Sikkerhedskopier sendes til lageret over HTTPS, medmindre du angiver et `http://`-endpoint. Amazon S3, Google Cloud Storage, Azure Blob Storage og Cloudflare R2 krypterer alt, hvad de gemmer; på andet lager skal du slå bucketens kryptering af data i hvile til. Destinationens loginoplysninger gemmes krypteret og vises aldrig igen.
- **Én ad gangen.** Én sikkerhedskopiering, gendannelse eller gendannelsesøvelse kører på hele installationen ad gangen. De andre venter på deres tur: en planlagt sikkerhedskopiering, der skal køre, mens en anden kører, starter, så snart den er færdig.
- **Kører igen efter en genstart.** Når OneUptime genstarter under en planlagt sikkerhedskopiering, som en opgradering gør, kører sikkerhedskopieringen igen 10 minutter senere. Den kører igen én gang: bliver også den kørsel afbrudt, kører den næste sikkerhedskopiering efter tidsplanen. Det, den afbrudte sikkerhedskopiering skrev, slettes, når der ikke er kommet noget til i 6 timer, da ClickHouse stadig kan være ved at skrive det.
- **En destination til hver installation.** En server, der kører på en kopi af denne installations database, for eksempel for at prøve en opgradering, har de samme backupindstillinger: den sikkerhedskopierer til den samme destination og sletter gamle sikkerhedskopier der. Slå dens planlagte sikkerhedskopier fra, eller giv den sin egen destination.

Hver sikkerhedskopi er en mappe for sig i destinationens mappe (`oneuptime/backups/`, medmindre du vælger en anden), opkaldt efter det tidspunkt, den startede, i UTC:

```text
oneuptime/backups/20261024T020000Z-3f2a9c1b/manifest.json
oneuptime/backups/20261024T020000Z-3f2a9c1b/postgres.dump
oneuptime/backups/20261024T020000Z-3f2a9c1b/clickhouse/
```

`manifest.json` skrives til sidst: den fortæller, hvad sikkerhedskopien rummer, og hvilken version af OneUptime der lavede den.

## Før du begynder

- **Enterprise Edition** med en licens, der omfatter sikkerhedskopier. Sikkerhedskopier kører i prøveperioden og henstandsperioden. Uden licens laves der ingen nye sikkerhedskopier, og gendannelse og sletning af sikkerhedskopier virker stadig. Se [Enterprise Edition](/docs/self-hosted/enterprise).
- **En masteradministrator.** Sikkerhedskopier opsættes i Admin Dashboard.
- **En bucket eller container kun til sikkerhedskopier** og loginoplysninger, der må læse, skrive, liste og slette i den.
- **En destination, som ClickHouse også når.** ClickHouse skriver selv sin sikkerhedskopi til lageret, så dets netværk skal kunne nå lageret, ligesom OneUptimes.
- **For at gendanne PostgreSQL en databasebruger, der må oprette databaser.** En gendannelse skriver i en ny database ved siden af den aktive. Den PostgreSQL, der følger med OneUptime, forbinder som superbruger, som må det.

## Opsæt sikkerhedskopier

:::steps
### Åbn siden med sikkerhedskopier

Gå i Admin Dashboard til **Indstillinger → Sikkerhedskopier**, og klik på **Opsæt sikkerhedskopier**.

### Vælg, hvor sikkerhedskopier gemmes

Vælg en af de anbefalede destinationer. Hvad hver af dem beder om, står under [Destinationer](#destinationer).

### Udfyld forbindelsen

Udfyld det, destinationen beder om. En mappe, en region og de indstillinger, de fleste lader være, venter under **Flere felter**, og **Opsætningsvejledning** åbner destinationens afsnit på denne side.

### Test destinationen

Klik på **Test destinationen**. OneUptime skriver, læser, lister og sletter en lille testfil, kontrollerer, at `pg_dump` kan sikkerhedskopiere din PostgreSQL, og beder ClickHouse skrive en testsikkerhedskopi af definitionerne af sine tabeller. Intet gemmes, og en kontrol, der mislykkes, fortæller, hvad du skal ændre.

### Vælg, hvornår sikkerhedskopier kører

Vælg **Hvor ofte** og klokkeslættet i **Kl. (UTC)**, og for ugentlige sikkerhedskopier **Ugedag**. **Behold sikkerhedskopier i (dage)** er 30, medmindre du ændrer det. Slå **Sikkerhedskopiér også ClickHouse** fra for kun at sikkerhedskopiere PostgreSQL.

### Begynd at sikkerhedskopiere

Klik på **Begynd at sikkerhedskopiere**. Den første sikkerhedskopi kører på det næste planlagte tidspunkt, og **Sikkerhedskopiér nu** starter en med det samme.
:::

Siden viser derefter, hvordan det går med sikkerhedskopierne: hvornår den seneste kørte, hvor stor den var, og hvor lang tid den tog, og hvornår den næste kører. En sikkerhedskopi, der er i gang, viser det trin, den er nået til, og **Se trin** viser hvert trin, mens det kører.

## Destinationer

| Destination | Lager | Logger ind med |
| --- | --- | --- |
| [Amazon S3](#amazon-s3) | Amazon S3 | En adgangsnøgle |
| [Cloudflare R2](#cloudflare-r2) | S3-kompatibelt lager | Et R2 API-token |
| [Backblaze B2](#backblaze-b2) | S3-kompatibelt lager | En applikationsnøgle |
| [Wasabi](#wasabi) | S3-kompatibelt lager | En adgangsnøgle |
| [MinIO](#minio) | S3-kompatibelt lager | En adgangsnøgle |
| [Google Cloud Storage](#google-cloud-storage) | Google Cloud Storage | En HMAC-nøgle |
| [Azure Blob Storage](#azure-blob-storage) | Azure Blob Storage | Et SAS-token eller en adgangsnøgle |
| [Andet S3-kompatibelt lager](#andet-s3-kompatibelt-lager) | S3-kompatibelt lager | En adgangsnøgle |

En nøgle til Amazon S3 eller andet S3-kompatibelt lager skal have `s3:PutObject`, `s3:GetObject`, `s3:ListBucket`, `s3:DeleteObject` og `s3:AbortMultipartUpload` på mappen og intet andet:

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

| Felt | Hvad du skal angive |
| --- | --- |
| **Bucket** | Den bucket, sikkerhedskopier skrives til. Brug den kun til sikkerhedskopier. |
| **Region** | Bucketens region. Den starter på `us-east-1`. |
| **Adgangsnøgle-id** | En adgangsnøgle med tilladelserne ovenfor. |
| **Hemmelig adgangsnøgle** | Nøglens hemmelighed. |
| **Mappe** | Under **Flere felter**. Står den tom, gemmes sikkerhedskopier i `oneuptime/backups/`. |

Amazon S3 krypterer hver fil, det gemmer, og OneUptime beder om det (SSE-S3) for hver fil, det skriver.

En bucket med Object Lock og en standardopbevaringsperiode virker også: med tilladelserne ovenfor kan OneUptimes nøgle ikke ændre eller fjerne en fil, før den periode er slut, så dine sikkerhedskopier er i sikkerhed selv for en, der overtager denne server. **Behold sikkerhedskopier i (dage)** tager stadig gamle sikkerhedskopier af listen, men i sådan en bucket skjuler det kun deres filer. Amazon S3 beholder dem, og tager betaling for dem, indtil bucketens opbevaringsperiode er slut, og en livscyklusregel for bucketen sletter ikke-aktuelle versioner. Vil du have en sikkerhedskopi tilbage, skal du fjerne sletningsmarkørerne for dens filer i Amazon S3 og derefter vælge **Find sikkerhedskopier**.

### Cloudflare R2

Angiv din kontos S3 API-adresse som **Endpoint**, `https://<account-id>.r2.cloudflarestorage.com`, fra bucketens indstillinger i R2. Angiv derefter **Bucket** og **Adgangsnøgle-id** og **Hemmelig adgangsnøgle** for et R2 API-token, der må læse og skrive objekter i den. Det koster intet at læse sikkerhedskopier tilbage fra R2.

### Backblaze B2

Angiv bucketens S3-endpoint, som vises på dens Buckets-side i Backblaze, for eksempel `https://s3.us-west-004.backblazeb2.com`, som **Endpoint**. Angiv derefter **Bucket** og en applikationsnøgles nøgle-id og nøgle som **Adgangsnøgle-id** og **Hemmelig adgangsnøgle**. Regionen læses fra endpointet.

### Wasabi

Angiv tjeneste-URL'en for bucketens region, for eksempel `https://s3.us-east-1.wasabisys.com`, som **Endpoint**, og derefter **Bucket** og en adgangsnøgle. Regionen læses fra endpointet.

### MinIO

Angiv din MinIO-servers S3 API-adresse, for eksempel `https://minio.example.com:9000`, som **Endpoint**, og derefter **Bucket** og en adgangsnøgle, hvis politik må læse, skrive, liste og slette i den. Både OneUptime og ClickHouse skal kunne nå adressen.

### Google Cloud Storage

Angiv **Bucket** og **HMAC-adgangsnøgle** og **HMAC-hemmelighed** for en tjenestekonto med rollen Storage Object Admin på bucketten. Opret nøglen i Cloud Storages indstillinger, på fanen Interoperabilitet. OneUptime og ClickHouse når bucketten gennem Cloud Storages S3-kompatible API.

### Azure Blob Storage

Angiv **Lagerkonto** og **Container**, og vælg under **Log ind med**, hvordan der logges ind: et **SAS-token** med tilladelserne Læs, Tilføj, Opret, Skriv, Slet og List på containeren, eller en **Adgangsnøgle** til lagerkontoen. Et SAS-token kan begrænses til containeren og er derfor det sikreste valg. **Cloud** og **Mappe** venter under **Flere felter**.

### Andet S3-kompatibelt lager

For Ceph, DigitalOcean Spaces, Hetzner Object Storage og alt lager med en S3 API angiver du dets S3-adresse som **Endpoint**, og derefter **Bucket** og en adgangsnøgle. **Region** under **Flere felter** skal kun angives, hvis lageret beder om en. Står den tom, læses den fra endpointet, ellers er den `us-east-1`. Når et internt Ceph RGW- eller MinIO-endepunkt bruger et HTTPS-certifikat signeret af en privat CA, skal du angive `ssl.trustedCaBundle` i Helm eller `TRUSTED_CA_CERTIFICATES_FILE` i Docker Compose, så både OneUptime og ClickHouse automatisk har tillid til det uden at deaktivere TLS-verifikation.

## Tidsplan og opbevaring

| Indstilling | Hvad den gør |
| --- | --- |
| **Hvor ofte** | **Hver time**, **Hver 6. time**, **Hver 12. time**, **Hver dag** eller **Hver uge**. Hver dag passer til de fleste installationer. |
| **Kl. (UTC)** | Den time, sikkerhedskopier starter, i UTC, med din egen tid vist ved siden af. Hver 6. eller 12. time regnes fra den: ved `02:00` kører sikkerhedskopier hver 6. time kl. 02:00, 08:00, 14:00 og 20:00. Sikkerhedskopier hver time kører på hele timen. |
| **Ugedag** | Den dag, ugentlige sikkerhedskopier kører. |
| **Behold sikkerhedskopier i (dage)** | Fra 1 til 3650 dage. 30, medmindre du ændrer det. |
| **Sikkerhedskopiér også ClickHouse** | Slået til, medmindre du slår det fra. PostgreSQL sikkerhedskopieres altid. |
| **Ugentlig gendannelsesøvelse** | Under **Flere felter**. Slået fra, medmindre du slår den til. Se [Gendannelsesøvelser](#gendannelsesøvelser). |

Efter hver sikkerhedskopi slettes de sikkerhedskopier, der startede for mere end **Behold sikkerhedskopier i (dage)** siden, på destinationen og fra listen, undtagen den nyeste sikkerhedskopi, der lykkedes, som beholdes, uanset hvor gammel den er. At slå sikkerhedskopier fra, eller en licens, der udløber, efterlader dig derfor aldrig uden en sikkerhedskopi at gendanne.

Med planlagte backups slået til tager en opgradering, der har databasemigreringer at køre, først en backup af PostgreSQL, vist som **Før en opgradering**: se [Den backup, der tages før en opgradering](/docs/installation/upgrading#den-backup-der-tages-før-en-opgradering). Den nyeste af dem gemmes også, uanset hvor gammel den er, indtil den næste opgraderings backup lykkes.

**Slå planlagte sikkerhedskopier fra** i statuskortets menu stopper tidsplanen. **Sikkerhedskopiér nu** virker stadig, og ingen sikkerhedskopi slettes. **Slå til** starter tidsplanen igen.

## Gendan en sikkerhedskopi

:::warning Hvad en gendannelse erstatter
En gendannelse erstatter de aktuelle data med sikkerhedskopiens. Alt, der er ændret, siden sikkerhedskopien blev lavet, går tabt, medmindre du først sikkerhedskopierer de aktuelle data.
:::

:::steps
### Vælg sikkerhedskopien

Klik i tabellen **Sikkerhedskopier** på **Gendan** ved den sikkerhedskopi, du vil tilbage til. OneUptime kontrollerer først sikkerhedskopien: at dens filer er på destinationen og uændrede, hvilken version af OneUptime der lavede den, og at denne server kan gendanne den.

### Vælg, hvad der skal gendannes

Markér **PostgreSQL: projekter, monitorer, hændelser, brugere**, **ClickHouse: logfiler, traces og metrics** eller begge. Dialogen viser, hvor mange projekter, brugere og monitorer sikkerhedskopien rummer, og hvor mange der er nu.

### Hold de aktuelle data sikre

**Sikkerhedskopiér de aktuelle data først** er markeret: gendannelsen begynder med en sikkerhedskopi af de data, den erstatter, så du kan vende tilbage til dem. Fjern kun markeringen, hvis du har en anden kopi, for uden den kan gendannelsen ikke fortrydes.

### Bekræft

Skriv `restore`, og klik på **Gendan**.
:::

En gendannelse kører trin for trin, og siden viser hvert af dem:

| Trin | Hvad der sker |
| --- | --- |
| **Kontrollér sikkerhedskopien** | Sikkerhedskopiens filer er der, og denne installation kan gendanne den. |
| **Sikkerhedskopiér de aktuelle data** | En sikkerhedskopi af de aktuelle data, medmindre du fjernede markeringen. |
| **Gendan PostgreSQL** | Sikkerhedskopien gendannes i en ny database ved siden af den aktive og kontrolleres. |
| **Gendan ClickHouse** | Den aktive telemetri lægges til side, og sikkerhedskopiens gendannes i stedet. |
| **Skift til de gendannede data** | Den gendannede database overtager den aktives navn på et øjeblik. |
| **Opdater de gendannede data** | Denne versions databasemigreringer kører på de gendannede data, og trinnet fortæller, hvis backupindstillinger der blev beholdt. |
| **Ryd op** | Det, der blev lagt til side, fjernes. |

OneUptime kører videre på de aktuelle data indtil skiftet, og intet, den bruger, ændres før da. En gendannelse, der mislykkes eller annulleres før skiftet, efterlader alt, som det var, og en, der mislykkes under skiftet, lægger det tilbage, den lagde til side. Telemetri, der ankommer, mens ClickHouse gendannes, gemmes ikke. Når PostgreSQL er gendannet, bliver du muligvis logget ud: log ind med en konto, der findes i sikkerhedskopien.

Backupindstillingerne ligger også i PostgreSQL. Når backuppen blev lavet på en anden destination, for eksempel en backup fra produktion, der gendannes på en staging-installation, beholder gendannelsen denne installations egne backupindstillinger: dens destination, legitimationsoplysninger, tidsplan og opbevaring. En gendannelse, der ikke kan beholde dem, slår planlagte sikkerhedskopier fra og siger det. En backup, der blev lavet på denne installations destination, som ved en flytning til en ny server, bringer de backupindstillinger tilbage, som den blev lavet med. Legitimationsoplysningerne er undtagelsen: gendannelsen beholder denne installations, dem der lige har læst backuppen, så en nøgle, der er skiftet, siden backuppen blev lavet, forbliver skiftet.

:::details Gendannelsen siger, at sikkerhedskopien blev lavet med en anden ENCRYPTION_SECRET
De loginoplysninger, OneUptime gemmer, som en destinations nøgle, er krypteret med `ENCRYPTION_SECRET`. Angiv den `ENCRYPTION_SECRET`, sikkerhedskopien blev lavet med, før du gendanner, ellers kan disse loginoplysninger ikke læses bagefter, login med adgangskode fejler, og OneUptime starter måske ikke igen, før du gør det. Vil du gendanne den alligevel, så sæt flueben i det felt, der siger det, i dialogen til gendannelse.
:::

## Gendannelsesøvelser

En sikkerhedskopi, der er skrevet, er endnu ikke en sikkerhedskopi, der kan gendannes. Slå **Ugentlig gendannelsesøvelse** til under **Flere felter**, hvor du vælger, hvornår sikkerhedskopier kører, så gendanner OneUptime én gang om ugen den nyeste sikkerhedskopi, der lykkedes, som en gendannelse ville, men i midlertidige databaser ved siden af de aktive. Intet, OneUptime bruger, ændres, og de midlertidige databaser slettes, uanset om øvelsen bestås eller mislykkes.

| Trin | Hvad der sker |
| --- | --- |
| **Kontrollér sikkerhedskopien** | Den nyeste sikkerhedskopi, der lykkedes, er på destinationen, uændret, og denne installation kan gendanne den. |
| **Gendan PostgreSQL** | Dumpet gendannes i en midlertidig database, dets SHA-256 tjekkes, og dets projekter, brugere, monitorer og statussider tælles op mod sikkerhedskopiens. |
| **Gendan ClickHouse** | Telemetrien gendannes i en midlertidig database, og dens tabeller og rækker tælles. |
| **Ryd op** | De midlertidige databaser slettes. |

Øvelsen kører på sikkerhedskopiernes tidspunkt på deres **Ugedag**, søndag, medmindre du har sat ugentlige sikkerhedskopier til en anden dag. Den venter på den sikkerhedskopi, der kører da, så den gendanner den sikkerhedskopi. Siden Sikkerhedskopier viser, hvornår øvelsen kører, ved siden af tidsplanen.

En øvelse kræver plads til en kopi mere af dataene. PostgreSQLs midlertidige database fylder lige så meget på PostgreSQL-serverens disk som databasen. ClickHouse gendannes kun, når dens disk har omkring 1,25 gange sikkerhedskopiens størrelse fri. Ellers siger trinnet hvorfor, og øvelsen gendanner og tjekker kun PostgreSQL.

Statuskortet viser, hvordan den seneste øvelse gik, **Gendannelsesøvelser** viser hver øvelse, og **Se trin** viser, hvad hvert trin fandt. En øvelse, der mislykkes, sendes på e-mail til hver masteradministrator. Serveropsætning i Admin Dashboard viser, hvornår en øvelse sidst blev bestået, og hvor lang tid gendannelsen tog. Er øvelser slået til, og ingen er bestået i 30 dage, siger den, at det ikke er bevist, at sikkerhedskopierne kan gendannes, og OneUptime-tilstand advarer.

En øvelse kræver en licens, der omfatter sikkerhedskopier, ligesom en ny sikkerhedskopi gør. Når OneUptime genstarter under en øvelse, slettes dens midlertidige databaser, og den næste øvelse kører en uge senere. Sådan en øvelse siger, at den ikke kunne køre, ligesom en, der ikke fandt nogen sikkerhedskopi at gendanne eller ikke kunne lave sin midlertidige database: den siger intet om sikkerhedskopien, og Serveropsætning tæller den ikke som en mislykket gendannelse.

## Flyt til en ny server

:::steps
### Angiv ENCRYPTION_SECRET først

Før den nye server starter første gang, skal den have den gamle installations `ENCRYPTION_SECRET` og dens andre nøgler: i `config.env` på Docker Compose og i chartets værdier på Kubernetes, som [Flyt OneUptime](/docs/installation/move) beskriver. En sikkerhedskopi kan gendannes på begge, så det flytter også en installation fra Docker Compose til Helm-chartet. Uden den gamle `ENCRYPTION_SECRET` kan de loginoplysninger, sikkerhedskopien rummer, ikke læses, login med adgangskode fejler, og OneUptime starter måske ikke på de gendannede data.

### Installér OneUptime på den nye server

Installér Enterprise Edition i den version, der lavede sikkerhedskopierne, eller en nyere.

### Opsæt den samme destination

Opsæt under **Indstillinger → Sikkerhedskopier** den destination, dine sikkerhedskopier ligger på. Siden finder de sikkerhedskopier, der allerede ligger der, og viser dem, klar til gendannelse. **Find sikkerhedskopier** i statuskortets menu søger igen.

### Gendan den nyeste sikkerhedskopi

Gendan den som ovenfor. En sikkerhedskopi, som en ældre version af OneUptime lavede, opdateres til denne version. En sikkerhedskopi, som en nyere version lavede, kan gendannes, når du har opdateret.
:::

## Når en sikkerhedskopi mislykkes

Statuskortet siger **Den seneste sikkerhedskopi mislykkedes** med fejlen, og **Se trin** viser det trin, den stoppede ved, og hvorfor. Hver masteradministrator får også en e-mail, højst én gang hver 12. time, så længe sikkerhedskopier bliver ved med at mislykkes. En mislykket gendannelse eller gendannelsesøvelse sendes altid på e-mail.

## Fejlfinding

:::details ClickHouse kan ikke nå destinationen
ClickHouse forbinder selv til lageret. Lad dets netværk nå destinationens adresse, ligesom OneUptimes, og test derefter destinationen igen.
:::

:::details pg_dump mangler eller er for gammel
Enterprise-imaget indeholder `pg_dump` og `pg_restore` 16, 17 og 18, som sikkerhedskopierer PostgreSQL 18 og alle tidligere versioner. På et andet image skal du installere PostgreSQL-klientværktøjerne eller sætte `BACKUP_POSTGRES_BIN_DIR` til den mappe, der indeholder dem. `pg_dump` skal være mindst lige så ny som din PostgreSQL-server.
:::

:::details Gendannelse af PostgreSQL kræver én ændring
En gendannelse, og en gendannelsesøvelse, opretter en database, hvilket OneUptimes databasebruger skal have lov til. Kør dette på PostgreSQL som superbruger med dit `DATABASE_USERNAME` i stedet for `oneuptime`, og gendan derefter igen:

```sql
ALTER USER oneuptime CREATEDB;
```
:::

:::details En sikkerhedskopi ligger på en tidligere destination
Når du har skiftet destination, bliver de sikkerhedskopier, der blev lavet på den gamle, stående i listen, markeret med **På en tidligere destination**. Opsæt den destination igen for at gendanne en af dem, eller slet den fra listen: dens filer bliver, hvor de er.
:::

## Næste trin

:::cards
- [Enterprise Edition](/docs/self-hosted/enterprise): Licenser, og hvad Enterprise Edition tilføjer.
- [Opgradering](/docs/installation/upgrading): Lav en sikkerhedskopi før hver opgradering.
- [Docker Compose](/docs/installation/docker-compose): Kør OneUptime på én server.
- [Nødgendannelse](/docs/installation/disaster-recovery): Hvad hver sikkerhedskopi kan miste, og hvordan du øver en gendannelse.
:::
