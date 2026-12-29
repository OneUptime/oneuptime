# AWS Security Hub

Importera fynd från [AWS Security Hub](https://aws.amazon.com/security-hub/) till säkerhetshändelserna i OneUptime: fynd från GuardDuty, Inspector, Macie och IAM Access Analyzer, Security Hubs egna kontrollkontroller och fynd från partnerprodukter. Där söker du i dem bredvid dina loggar, spårningar och mätvärden, korrelerar dem med alla andra källor och larmar jouren för dem som spelar roll. OneUptime läser dem med en åtkomstnyckel eller en IAM-roll som du bara tillåter en enda skrivskyddad åtgärd, och ändrar ingenting i AWS. Det finns ingen agent, EventBridge-regel eller S3-export att konfigurera.

:::cards
- [Konfigurera anslutningen](#konfigurera-anslutningen): En IAM-policy, en åtkomstnyckel och anslutningens formulär.
- [Logga in på en IAM-roll](#logga-in-på-en-iam-roll): Läs ett annat AWS-konto, eller lagra ingen nyckel i OneUptime.
- [Vad som importeras](#vad-som-importeras): Hur varje fynd blir en säkerhetshändelse.
- [Så fungerar avsökningen](#så-fungerar-avsökningen): Det fönster som varje avsökning läser, och varför det överlappar det föregående med 10 minuter.
- [Felsökning](#felsökning): Vad varje fel betyder och vad du ska ändra.
:::

## Så fungerar det

```mermaid title="Från fynd till säkerhetshändelse"
flowchart TB
    finding["En tjänst eller en<br/>kontrollkontroll<br/>skapar ett fynd"] --> poll["OneUptime avsöker<br/>med anslutningens<br/>intervall"]
    poll --> sign["Den signerar<br/>begäran med din<br/>nyckel eller roll"]
    sign --> list["Den listar de fynd<br/>som har skapats<br/>sedan sist"]
    list --> event["Vart och ett sparas<br/>som Detection eller<br/>Compliance Finding"]
```

Varje minut avsöker OneUptime varje aktiverad anslutning vars avsökningsintervall har passerat. En avsökning anropar Security Hubs `GetFindings` i din region, signerad med [Signature Version 4](https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html), för de fynd som har skapats sedan förra avsökningen. Den sparar vart och ett som en [OCSF](https://schema.ocsf.io/)-händelse: en kontrollkontroll som ett Compliance Finding (klass `2003`), och alla andra fynd som ett Detection Finding (klass `2004`). Identifieringsregler, monitorer och instrumentpaneler behandlar det sedan som en säkerhetshändelse från vilken annan källa som helst.

## Innan du börjar

- I OneUptime rollen Projektägare, Projektadministratör eller Säkerhetsadministratör. Säkerhetsmedlem och Säkerhetstittare kan se anslutningar och deras körningshistorik, men inte ändra dem.
- Ett AWS-konto med Security Hub aktiverat i den region som du ansluter. Security Hub är regionalt: en anslutning läser de fynd som ett konto har i en region.
- För att läsa alla kontons och regioners fynd via en anslutning: Security Hubs delegerade administratörskonto, i sin hemregion, med [aggregering mellan regioner](https://docs.aws.amazon.com/securityhub/latest/userguide/finding-aggregation.html) påslagen. **Security Hub → Settings → Regions** visar hemregionen.
- Utgående HTTPS från OneUptime-appen och -workerna till `securityhub.<region>.amazonaws.com`, eller `securityhub.<region>.amazonaws.com.cn` i Kina, och en korrekt klocka på deras värdar: AWS avvisar en begäran som är signerad med mer än 5 minuters avvikelse.
- För att logga in på en IAM-roll, utgående HTTPS till AWS STS också: `sts.us-east-1.amazonaws.com`, eller `sts.us-gov-west-1.amazonaws.com` för GovCloud-regionerna och `sts.cn-north-1.amazonaws.com.cn` för Kina.

## Konfigurera anslutningen

Anslutningen signerar sina begäranden med en IAM-åtkomstnyckel. Nyckelns identitet behöver en enda åtgärd, `securityhub:GetFindings`, och inget annat: anslutningen ändrar aldrig ett fynd. Den kan också [logga in på en IAM-roll](#logga-in-på-en-iam-roll) innan den läser, och på din egen server kan den [klara sig helt utan lagrad nyckel](#lagra-ingen-nyckel-i-oneuptime).

:::steps
### Tillåt läsning av fynd

Öppna **Policies → Create policy** i [IAM-konsolen](https://console.aws.amazon.com/iam/), välj **JSON** och klistra in den här policyn. Ge den ett namn, till exempel `OneUptimeSecurityHubRead`:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "securityhub:GetFindings",
      "Resource": "*"
    }
  ]
}
```

`GetFindings` kan inte begränsas till en resurs, så `Resource` förblir `*`. Den hanterade policyn `AWSSecurityHubReadOnlyAccess` fungerar också, men tillåter mer.

### Skapa en åtkomstnyckel

1. Öppna **Users → Create user**, ge användaren ett namn, till exempel `oneuptime-security-hub`, låt konsolåtkomst vara avstängd och koppla policyn. För andra kontons fynd gör du detta i det delegerade administratörskontot.
2. Öppna användaren, sedan **Security credentials → Access keys → Create access key**, och välj **Third-party service**.
3. Kopiera **Åtkomstnyckel-ID** och **Hemlig åtkomstnyckel**. AWS visar hemligheten bara en gång.

### Lägg till anslutningen i OneUptime

Öppna **Produkter → Säkerhetshändelser → Anslutningar** (`/dashboard/{projectId}/security-events/connections`), klicka på **Lägg till anslutning**, välj **AWS Security Hub** och klicka på **Nästa**. Fyll i inställningarna i tabellen nedan, klicka på **Nästa** och klistra in hemligheten i **Hemlig åtkomstnyckel**.

### Testa den innan du sparar

Klicka på **Testa de här inställningarna** under **Testa innan du sparar**. Testet signerar en begäran med värdena i formuläret och sparar ingenting, så en fel nyckel eller en saknad behörighet syns innan anslutningen finns. Klicka sedan på **Nästa**, ge anslutningen ett **Namn** och skapa den.
:::

| Inställning | Vad du anger |
| --- | --- |
| **Region** | Regionens kod, till exempel `us-east-1`, `eu-central-1` eller `us-gov-west-1`: för andra kontons fynd administratörskontots hemregion. |
| **Så loggar OneUptime in** | Med en **Åtkomstnyckel**, eller som **Den här serverns AWS-identitet**, där ingen nyckel lagras. Formuläret frågar bara på en server som [tillåter det](#lagra-ingen-nyckel-i-oneuptime). |
| **Åtkomstnyckel-ID** | Nyckelns ID: 16 till 128 bokstäver eller siffror, oftast 20 som börjar med `AKIA`, eller `ASIA` för tillfälliga autentiseringsuppgifter. |
| **IAM-rollens ARN** | Valfritt: rollen som OneUptime [loggar in på](#logga-in-på-en-iam-roll) innan den läser. Med en åtkomstnyckel finns den under **Fler fält**. |
| **Hemlig åtkomstnyckel** | Nyckelns hemlighet. Den krypteras, returneras aldrig av API:t och visas aldrig igen. Ersätt den med **Uppdatera inloggningsuppgifter** på anslutningen. |
| **Sessionstoken** | Bara för tillfälliga autentiseringsuppgifter, som behöver den: en `ASIA`-nyckel avvisas utan den, och en `AKIA`-nyckel avvisas med den. |

Tillfälliga autentiseringsuppgifter från `aws sts assume-role` eller `aws sts get-session-token` går ut, för en antagen roll efter högst 12 timmar, och avsökningen stannar tills du klistrar in nya med **Uppdatera inloggningsuppgifter**. För att fortsätta avsöka utan tillsyn låter du OneUptime [logga in på rollen själv](#logga-in-på-en-iam-roll), eller använder en långlivad nyckel med den här snäva policyn, roterad enligt ditt eget schema. För att byta från tillfälliga autentiseringsuppgifter till en långlivad nyckel anger du den nya nyckeln i **Uppdatera inloggningsuppgifter** och slår på **Ta bort det lagrade fältet Sessionstoken**.

Steget **Hämtning** har också en valfri **Beskrivning**, **Hämtningsintervall (minuter)**, ett heltal från `1` till `1440` som börjar på `5`, och **Aktiverad**, som börjar påslagen.

## Logga in på en IAM-roll

En anslutning kan logga in på en IAM-roll innan den läser, till exempel en roll i Security Hubs administratörskonto när din åtkomstnyckel tillhör ett annat konto. Varje session med rollen varar en timme, och OneUptime hämtar nästa innan den slutar.

:::steps
### Skapa rollen

Skapa en roll i det konto vars fynd du vill ha, med policyn `OneUptimeSecurityHubRead` från [Konfigurera anslutningen](#konfigurera-anslutningen) och en förtroendepolicy som den här:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Principal": { "AWS": "arn:aws:iam::123456789012:root" },
      "Action": "sts:AssumeRole",
      "Condition": {
        "StringEquals": {
          "sts:ExternalId": "oneuptime-0123456789abcdef0123456789abcdef"
        }
      }
    }
  ]
}
```

Formuläret har din redo att kopiera, med ditt projekts eget externa ID: öppna **Konfigurera rollen i AWS** under **IAM-rollens ARN**. Med en åtkomstnyckel sätter du in nyckelns AWS-konto i stället för `123456789012`.

### Låt OneUptime logga in på den

Koppla den här policyn, med din rolls ARN, till åtkomstnyckelns användare eller till rollen som din OneUptime-server körs som:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "sts:AssumeRole",
      "Resource": "arn:aws:iam::123456789012:role/OneUptimeSecurityHub"
    }
  ]
}
```

Mer behövs inte: det är rollen som läser fynden.

### Ange rollen

Ange rollens ARN som **IAM-rollens ARN** i anslutningens formulär och klicka på **Testa de här inställningarna**. **Sign in to the IAM role** är en egen kontroll, så du ser vilken sida som ska rättas.
:::

Det externa ID:t är ditt projekts eget och är ingen hemlighet. När OneUptime loggar in som sin egen server avvisar det en roll vars förtroendepolicy inte kräver det ID:t: alla projekt på servern loggar in som samma identitet, så vilket som helst av dem som känner till rollens ARN skulle kunna läsa ditt konto. Kontrollen körs ungefär en gång om dagen och syns i rollens CloudTrail som en `AccessDenied` för `sts:AssumeRole`.

## Lagra ingen nyckel i OneUptime

På en server som du själv driver kan en anslutning logga in som den AWS-identitet som servern redan har, till exempel IAM-rollen för dess podd på Amazon EKS. Ingen nyckel lagras, och autentiseringsuppgifterna förnyas av sig själva. [Logga in med serverns IAM-roll](/docs/emails/email-providers#logga-in-med-serverns-iam-roll) visar hur du kör OneUptime som en roll på Amazon EKS, ECS och EC2, och utanför AWS.

> [!WARNING]
> Servern har en enda AWS-identitet för alla sina projekt. När du har tillåtit det kan alla som kan lägga till en anslutning, i vilket projekt som helst, läsa de fynd som den identiteten kan läsa. Låt det vara avstängt när projekt på servern tillhör personer som inte bör se dem. OneUptime Cloud tillåter det aldrig.

Det är avstängt tills den som driver servern tillåter det:

:::tabs
@tab Docker Compose
Ange det i `config.env` och kör sedan `npm start`:

```bash title="config.env"
SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY=true
```
@tab Kubernetes
Ange det i dina Helm-värden och kör sedan `helm upgrade`:

```yaml title="values.yaml"
securityEventConnections:
  allowServerAwsIdentity: true
```
:::

Anslutningens formulär frågar nu **Så loggar OneUptime in**. Välj **Den här serverns AWS-identitet**, så ber det inte om någon nyckel. Utan **IAM-rollens ARN** är det serverns egen roll som läser fynden och behöver policyn `OneUptimeSecurityHubRead`. Med en ARN loggar OneUptime först in på den rollen. När servern har en åtkomstnyckel för [Cloud Connect](/docs/telemetry/cloud-accounts) i `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` är det den nyckelns användare som loggar in på rollen.

Stänger du av inställningen igen stannar de här anslutningarna vid sin nästa avsökning. Ge var och en av dem en åtkomstnyckel för att fortsätta.

### Med Terraform

Samma anslutning i [Terraform-providern](/docs/terraform/index). Det finns ingen nyckel att lagra, så `secrets` är ett tomt objekt:

```hcl title="security-hub.tf"
resource "oneuptime_security_event_connection" "security_hub" {
  name           = "Security Hub"
  provider_value = "aws-security-hub"

  config = jsonencode({
    region     = "us-east-1"
    authMethod = "server-identity"
    roleArn    = "arn:aws:iam::123456789012:role/OneUptimeSecurityHub"
  })
  secrets = jsonencode({})
}
```

För att logga in med en åtkomstnyckel utelämnar du `authMethod`, lägger till `accessKeyId` i `config` och sätter `secretAccessKey` i `secrets`. `roleArn` är valfri i båda fallen.

## Vad som importeras

Varje fynd blir en händelse, med leverantören `Amazon Web Services` och produkten `AWS Security Hub`. Ett fynd med ett `Compliance`-objekt, en kontrollkontroll mot en standard som AWS Foundational Security Best Practices eller CIS, blir ett Compliance Finding (OCSF-klass `2003`). Alla andra fynd blir ett Detection Finding (OCSF-klass `2004`).

| Fyndfält | OneUptime-kolumn |
| --- | --- |
| `Id`, en ARN för fynd som AWS skapar | Händelse-UID, som även dubbletter tas bort efter |
| `CreatedAt`, annars `UpdatedAt`, annars `FirstObservedAt` | Händelsens tid |
| `Title` | Regelnamn |
| `GeneratorId`, till exempel GuardDuty-fyndtypen eller kontrollens ID | Regel-ID |
| `Title`, annars `Description` | Meddelande |
| `Severity.Label`, annars ett band av `Severity.Normalized` | Allvarlighetsgrad |
| `Workflow.Status`: `NEW`, `NOTIFIED`, `RESOLVED` eller `SUPPRESSED`, annars det äldre `WorkflowState` | Status |
| `Types` under `TTPs/`: `TTPs/Initial Access/...` blir `TA0001` | MITRE ATT&CK-taktiker och -tekniker |
| IAM-användaren för en åtkomstnyckel- eller användarresurs, `Network.SourceIpV4` eller `SourceIpV6`, `Process.Name` eller `Process.Path` | Aktörens användare, IP och process |
| `Process.Name` och `Process.Path` | Processens namn och sökväg. Ett fynd anger varken en kommandorad eller en överordnad process. |
| Instans-ID:t för en `AwsEc2Instance`-resurs, `Network.DestinationIpV4` eller `DestinationIpV6`, `Network.DestinationPort`, det första `Resources[].Id` | Målets värd, IP, port och resurs |
| Dessa, varje `Resources[].Id`, `AwsAccountId`, nätverkets domäner, namn på skadlig kod och värden från hotinformation | Observables |
| Hela fyndet, utplattat till nycklar med punkter, till exempel `Compliance.Status` och `Remediation.Recommendation.Url` | `attributes` |

När ett fynd saknar `Severity.Label` avgör `Severity.Normalized`: `0` är Informational, `1` till `39` Low, `40` till `69` Medium, `70` till `89` High och `90` till `100` Critical. Ett fynd som Security Hub uppdaterar senare, med en ny `Workflow.Status` eller en kontroll som nu godkänns, behåller sitt `Id`, så det importeras inte igen: händelsen behåller fyndet som det var vid importen.

## Så fungerar avsökningen

Varje avsökning listar de fynd som har skapats i dess fönster, de äldsta först, 100 per sida, och följer `NextToken` tills den har läst hela fönstret:

```text
POST https://securityhub.{region}.amazonaws.com/findings
    {"Filters": {"CreatedAt": [{"Start": "{window start}", "End": "{window end}"}]},
     "SortCriteria": [{"Field": "CreatedAt", "SortOrder": "asc"}],
     "MaxResults": 100}
```

- **Skapandetiden är markören.** Fynd listas efter `CreatedAt`, aldrig efter `FirstObservedAt`. GuardDuty skapar ett fynd när den har sett tillräckligt med aktivitet, och en kontrollkontroll när Security Hub kontrollerar resursen första gången, timmar eller dagar efter att aktiviteten började. En markör på observationstiden skulle hoppa över dem.
- **Den första avsökningen ser 24 timmar bakåt**, så att en ny anslutning direkt visar sina senaste fynd.
- **Varje senare avsökning börjar 10 minuter före den sparade markören.** `CreatedAt` sätts av tjänsten som hittade problemet, och fyndet når Security Hub senare: GuardDuty skickar nya fynd inom fem minuter, och en misslyckad leverans via EventBridge försöks igen i upp till 24 timmar. Överlappningen läser sådana fynd vid nästa avsökning. En gång i timmen läser en avsökning även de 3 timmarna före markören igen, och dess kontroll **Read late records** visar vad den hittade, så ett fynd som når Security Hub upp till 2 timmar för sent läses inom ungefär en timme. Ett fynd som kommer mer än 2 timmar efter sitt `CreatedAt` kan hamna bakom markören: importera dess tidsintervall för att hämta det.
- **En avsökning läser högst 24 timmar förbi markören.** En anslutning vars markör har hamnat efter kommer ikapp i en serie fönster på 24 timmar, och dess **Hälsa** visar **Kommer ikapp**.
- **Dubbletter tas bort efter fyndets `Id`** inom projektet, så att överlappningen, ett upprepat fönster och en import aldrig sparar ett fynd två gånger.

### När ett fönster innehåller mer än en avsökning kan läsa

En avsökning skickar högst 20 begäranden med 100 fynd: 2 000 fynd. När ett fönster innehåller fler blir körningen **Delvis**, med en varning som:

```text
Stopped after 20 findings requests (the per-run request limit) before the window was fully read. The last finding read was created at 2026-09-14T08:12:44.000Z.
```

Fynd läses de äldsta först, så OneUptime flyttar markören till skapandetiden för det senast lästa fyndet, och nästa avsökning börjar där, utan överlappningen på 10 minuter, med samma fönsterlängd. Ett upptaget konto kommer ikapp ungefär 2 000 fynd per avsökning i stället för att läsa samma fynd igen. Överlappningen kommer tillbaka när markören har flyttats 10 minuter förbi den punkten.

När en körning inte alls kommer förbi den sparade markören, till exempel för att de 10 minuterna av överlappning ensamma innehåller mer än 2 000 fynd, gör OneUptime i stället fönstret kortare:

1. **Smalna av.** Nästa avsökning läser ett fönster som är hälften så långt, från samma startpunkt, och fortsätter att halvera tills ett fönster läses helt, ner till en minut. Körningens varning säger det: `This window holds more records than one poll can read; the next poll reads a {n} minute window from the same starting point.`
2. **Växa igen.** När ett fönster har lästs helt är nästa dubbelt så långt igen, upp till 24 timmar.
3. **Gå förbi en enda minut.** Om till och med en minut innehåller mer än en avsökning kan läsa går avsökningen förbi den, så att nyare fynd fortsätter att komma, och senare avsökningars överlappning når inte längre tillbaka till den. Körningen förblir **Delvis**, och **Senaste fel** lyder `More records were created in the one minute from {cursor} to {end} than one poll can read. Polling moved past this minute so newer records keep arriving; use Import this time range in Diagnostics on this minute to recover what one run can read.` Importera den minuten med **Importera det här tidsintervallet** för att hämta det som en körning kan läsa.

En körning som misslyckas helt, med ett fel från AWS, behåller markören och fönsterlängden, och nästa avsökning läser samma fönster igen. Det enda undantaget är en begäran som fick tidsgräns: markören stannar, men nästa fönster är hälften så långt, eftersom ett fönster som är för tungt för att besvaras i tid skulle få tidsgräns vid varje försök. Att ändra **Hämtningsintervall (minuter)** ändrar inget av detta: det avgör hur ofta en avsökning startar, inte var dess fönster börjar.

### Kör, förhandsgranska och importera vid behov

Klicka på **Diagnostik** på en anslutning för att se dess senaste körningar och arbeta med den manuellt. Alla som kan ändra anslutningen kan starta de här åtgärderna; alla som kan se den kan läsa historiken.

- **Kör nu** startar en avsökning direkt, med den vanliga markören, även när anslutningen inte är **Aktiverad**.
- **Förhandsgranska fynd** läser ett tidsintervall på upp till 7 dagar och importerar ingenting.
- **Importera det här tidsintervallet** importerar ett intervall på upp till 7 dagar, efter att du har bekräftat, utan att flytta markören. Fynd som redan har importerats hoppas över.
- **Kopiera diagnostik** på en körning kopierar dess rapport till supporten. Den innehåller aldrig autentiseringsuppgifter.

## Testa anslutningen

**Testa anslutningen** på en anslutnings rad och **Testa de här inställningarna** i formuläret körs i API-processen, inte i en bakgrundsworker, så att ett test svarar även när det är workerna som är problemet. Det kör de här kontrollerna i ordning:

| Kontroll | Vad den kontrollerar |
| --- | --- |
| **Konfiguration** | Varje inställning finns och är korrekt formaterad. Ingenting kontaktas när detta misslyckas. |
| **Authenticate with AWS** | AWS godtar en signerad `GetFindings`-begäran för ett fynd som har skapats under de senaste 24 timmarna. AWS kontrollerar signaturen före IAM-policyn, så ett avslag från policyn klarar ändå den här kontrollen: nyckeln är rätt. Med en roll: AWS godtar identiteten som loggar in på den. |
| **Sign in to the IAM role** | Bara med en roll: dess förtroendepolicy släpper in OneUptime med ditt projekts externa ID. |
| **Read findings** | Security Hub besvarar den begäran: identiteten får anropa `securityhub:GetFindings`, och Security Hub är aktiverat i regionen. |
| **Findings available to import** | Hur många fynd som har skapats under de senaste 24 timmarna och de senaste 7 dagarna, en sida på 100 för varje, så `100+` betyder fler. Inga på 7 dagar är en varning, inte ett fel. |
| **Background workers**, **Poll scheduler**, **Security event storage** | OneUptimes egen sida: en process tar jobben från Worker-kön, avsökningsjobbet körs varje minut och lagringen för säkerhetshändelser svarar. |
| **Schemalagd hämtning** | För en sparad anslutning: avsökningen är påslagen, ingen körning har fastnat i väntan på en worker och avsökningar körs i tid. |

Varje begäran i ett test har en tidsgräns på 20 sekunder. Ett test importerar aldrig något och flyttar aldrig markören, och varje kontroll som misslyckas säger vad du ska ändra.

## Felsökning

Anslutningens **Senaste fel** sparar hela felmeddelandet, med autentiseringsuppgifter maskerade, bakom ett prefix som namnger det steg som misslyckades. När en anslutning har ett fel väljer du **Visa fel** i dess kolumn **Åtgärder** för att läsa det, och **Kopiera fel** i dialogrutan för att kopiera det. Ett meddelande som börjar med `AWS Security Hub findings request` gäller läsningen av fynden: slå upp det som följer. De andra gäller inloggningen på en roll, eller som servern.

:::details Senaste fel nämner en roll, åtkomstnyckeln eller serverns AWS-identitet
- `AWS did not let the access key sign in to the role` eller `AWS did not let OneUptime sign in to the role`: rollen finns inte, dess förtroendepolicy nämner ett annat konto eller ett annat externt ID, eller identiteten som loggar in har inte tillåtelse till `sts:AssumeRole` på den. Jämför båda policyerna med [Logga in på en IAM-roll](#logga-in-på-en-iam-roll).
- `The role lets OneUptime sign in without your project's external ID`: lägg till villkoret `sts:ExternalId` från **Konfigurera rollen i AWS** i rollens förtroendepolicy. Kör sedan **Testa anslutningen**, som kontrollerar rollen igen direkt.
- `AWS did not accept the access key`: den är felskriven, borttagen eller inaktiverad, eller så har dess tillfälliga autentiseringsuppgifter gått ut. Spara en ny med **Uppdatera inloggningsuppgifter**.
- `This OneUptime does not let connections sign in as its own AWS identity`: serverns inställning är avstängd. Be den som driver den att [tillåta det](#lagra-ingen-nyckel-i-oneuptime), eller ge anslutningen en åtkomstnyckel.
- `This server has no AWS credentials of its own that work` eller `AWS did not accept this server's own AWS credentials`: servern körs inte som någon IAM-roll, eller så är dess autentiseringsuppgifter fel. Serverns logg säger vad den försökte med.
- `AWS did not answer while OneUptime signed in to the role`: kontrollera DNS, brandväggar och proxyservrar mellan OneUptime-appen och -workerna och AWS STS, vars adresser finns i [Innan du börjar](#innan-du-börjar).
:::

:::details Senaste fel säger `failed (HTTP 401)` eller `failed (HTTP 403)`
AWS avvisade begäran. Meddelandet citerar AWS felkod, eller AWS egna ord när ingen kod skickades:

- `AccessDeniedException`, eller `is not authorized to perform`: nyckeln är rätt, men dess identitet får inte anropa `securityhub:GetFindings`. Koppla policyn från [Konfigurera anslutningen](#konfigurera-anslutningen). En permissions boundary eller en service control policy kan också neka den.
- `InvalidAccessException`, eller `is not subscribed to AWS Security Hub`: Security Hub är inte aktiverat för det här kontot i den här **Region**, eller så är kontot inte dess administratör där.
- `InvalidSignatureException` eller `SignatureDoesNotMatch`, eller `The request signature we calculated does not match`: **Hemlig åtkomstnyckel** hör inte till **Åtkomstnyckel-ID**. Skapa en ny åtkomstnyckel och spara den med **Uppdatera inloggningsuppgifter**.
- `UnrecognizedClientException` eller `InvalidClientTokenId`, eller `The security token included in the request is invalid`: AWS känner inte till **Åtkomstnyckel-ID**. Det är felstavat, borttaget, inaktiverat eller från en annan partition, eller så är det en tillfällig nyckel utan sin **Sessionstoken**.
- `ExpiredTokenException`, eller `The security token included in the request is expired`: de tillfälliga autentiseringsuppgifterna har gått ut. Utfärda nya, eller byt till en långlivad nyckel.
- `RequestTimeTooSkewed` eller `RequestExpired`, eller `Signature expired`: klockan på OneUptime-värdarna går mer än 5 minuter fel. Rätta NTP på app- och workervärdarna.
- Ingen kod alls: AWS sa inte om det var nyckeln eller policyn som avvisade den. Kontrollera nyckeln först, sedan policyn.
:::

:::details Senaste fel säger `failed (HTTP ...)` med en annan status
- `HTTP 404`: ingen Security Hub-slutpunkt svarade i den här **Region**. Jämför den med regionmenyn i AWS-konsolen: `us-east-1`, inte `us-east1` eller `N. Virginia`.
- `HTTP 429`: kontot nådde Security Hubs gräns, 3 `GetFindings`-begäranden per sekund i en region. Nästa avsökning försöker igen. Om det fortsätter, leta efter ett annat verktyg eller en annan anslutning som läser samma konto och region.
- `HTTP 5xx`: Security Hub hade ett problem på sin sida. Nästa avsökning försöker igen.
- `HTTP 400`: Security Hub avvisade frågan, som OneUptime bygger, inte dina inställningar. Skicka meddelandet till OneUptimes support.
:::

:::details Senaste fel säger `returned` eller `did not complete`
- `returned a non-JSON body` eller `returned an unrecognized response shape`: något annat än Security Hub svarade, till exempel en proxys inloggningssida eller en gateway som skriver om svar. Det rapporteras i stället för att tas som ett tomt fönster, så att markören aldrig flyttas förbi fynd som ingen har läst.
- `did not complete`: begäran fick inget svar: en tidsgräns, ett namn som inte kan slås upp, ett certifikat som OneUptime inte litar på, eller en avvisad adress. Security Hubs slutpunkter är offentliga, så kontrollera DNS, brandväggar och proxyer mellan OneUptime-appen och -workerna och `securityhub.<region>.amazonaws.com`.
:::

:::details Senast hämtad är Aldrig och Senaste fel är tomt
Ingen avsökning har slutförts för den här anslutningen. Kör **Testa anslutningen**: dess kontroller **Background workers** och **Poll scheduler** namnger orsaken. På en egenvärdad installation är den vanliga orsaken `DISABLE_QUEUE_WORKERS=true` på appen, utan en separat worker-distribution som tar jobben: sätt den till `false`, eller kör worker-distributionen (Helm: `worker.enabled: true`).
:::

:::details En körning är Delvis
- `Stopped after 20 findings requests`: fönstret innehöll mer än de 2 000 fynd som en körning läser. Ingenting går förlorat: nästa avsökning börjar efter det senast lästa fyndet. En anslutning som förblir **Delvis** avsökning efter avsökning håller på att komma ikapp en eftersläpning, och dess **Senast hämtad** och **Senast importerade händelse** fortsätter att flytta fram. Om den aldrig kommer ikapp skapar kontot mer än 2 000 fynd per avsökningsintervall: gör **Hämtningsintervall (minuter)** kortare.
- `More records were created in the one minute from ... than one poll can read`: avsökningen gick förbi den minuten. Importera den med **Importera det här tidsintervallet** i **Diagnostik**. En import läser lika mycket som en avsökning.
:::

:::details Testet lyckas, men ingenting importeras
Läs **Findings available to import** i testets rapport. `0` de senaste 7 dagarna betyder att Security Hub inte har skapat något fynd i det här kontot och den här regionen: kontrollera att GuardDuty, Inspector eller en säkerhetsstandard är påslagen där. För att se andra kontons och regioners fynd ansluter du administratörskontot i dess hemregion.
:::

:::details Ett fynd i Security Hub-konsolen kom aldrig fram
Jämför dess `CreatedAt` med dess `ProcessedAt`, när Security Hub tog emot det. Ett fynd som kom mer än 2 timmar efter sitt `CreatedAt` kan hamna bakom markören: importera dess `CreatedAt` med **Importera det här tidsintervallet**.
:::

## Vad du får

- **Sök.** Filtrera fynd efter allvarlighetsgrad, status, regel, konto, resurs eller vilken observable som helst i utforskaren för säkerhetshändelser, bredvid alla andra källor.
- **Korrelation.** Varje fynds användare, instanser, IP-adresser, resurs-ARN:er och konto-ID:n indexeras som observables, så en sökning hittar allt som nämner dem.
- **Identifieringsregler.** Sigma-regler som körs enligt ett schema över dina säkerhetshändelser och öppnar larm som larmar jouren.
- **Monitorer.** Monitorer för säkerhetshändelser räknar matchande händelser, till exempel nya kritiska GuardDuty-fynd eller misslyckade kontroller, och öppnar incidenter eller larm över en tröskel.

Säkerhetshändelser debiteras som resten av din telemetri, per inmatad GB. Se [Priser](https://oneuptime.com/pricing).

## Nästa steg

:::cards
- [Säkerhetshändelser](/docs/telemetry/security-events): Sök, korrelera och larma på det du importerar.
- [Okta System Log](/docs/integrations/okta): Importera även inloggningarna från din identitetsleverantör.
- [Roller](/docs/permissions/reference#roller): Vad Security-rollerna kan se och ändra.
- [Översikt över integrationer](/docs/integrations/index): De andra verktygen du kan ansluta.
:::
