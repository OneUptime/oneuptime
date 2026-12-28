# E-postleverantörer

Skicka OneUptimes e-post via en e-postleverantörs HTTPS-API i stället för via en SMTP-server: Amazon SES, SendGrid, Mailgun, Postmark eller Resend. Ett projekt väljer en av dem för en SMTP-konfiguration, och en egenvärdad installation kan skicka all sin egen e-post via en av dem. API:et nås över HTTPS på port 443, så e-posten går ut även från nätverk som blockerar SMTP-portarna, och varje leverantörs nyckel sparas krypterad.

:::cards
- [Amazon SES](#amazon-ses): En IAM-åtkomstnyckel, en IAM-roll i ditt AWS-konto eller serverns egen IAM-roll, och regionen där din avsändare är verifierad.
- [SendGrid](#sendgrid): En API-nyckel med åtkomsten Mail Send.
- [Mailgun](#mailgun): En API-nyckel, den sändande domänen och dess region.
- [Postmark](#postmark): Serverns API-token.
- [Resend](#resend): En API-nyckel med behörighet att skicka.
- [Miljövariabler](#ange-serverns-e-post-med-miljövariabler): Ange e-posten för en egenvärdad server från Helm-values eller `config.env`.
- [Felsökning](#felsökning): Vad varje leverantörs avvisning betyder.
:::

## Välj en leverantör

:::tabs
@tab Projekt
Öppna **Fler inställningar** under **Projektinställningar > Aviseringar > Aviseringskanaler** och klicka på **Skapa SMTP-konfiguration** i kortet **Anpassade SMTP-konfigurationer**. I steget **Leverantör** anger du ett **Namn** och väljer leverantören. Nästa steg frågar efter den leverantörens inställningar, och steget **Avsändare** efter **E-post från** och **Från-namn**. När konfigurationen är sparad kontrollerar **Skicka test-e-post** på dess rad att den fungerar.
@tab Egenvärdad instans
Öppna **Inställningar** i Admin Dashboard och sedan **Notifieringar > E-post**. Klicka i kortet **E-post-serverinställningar** på **Redigera server** och välj leverantören som **Typ av e-postserver**. Leverantörens kort visas nedanför, till exempel **Amazon SES-inställningar**: klicka på dess redigeringsknapp, till exempel **Redigera Amazon SES**, och fyll i leverantörens inställningar och steget **Avsändare**. Så länge något saknas visar kortet vad som fattas, och varje e-postmeddelande avvisas med besked om vilken inställning som ska fyllas i. En server som distribueras från kod kan i stället ange dem med miljövariabler: se [Ange serverns e-post med miljövariabler](#ange-serverns-e-post-med-miljövariabler).
:::

| Leverantör | Vad den frågar efter | Vart OneUptime skickar |
| --- | --- | --- |
| Amazon SES | Åtkomstnyckel-ID, Hemlig åtkomstnyckel, Region | `https://email.<region>.amazonaws.com` (SES API v2) |
| SendGrid | API-nyckel | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | API-nyckel, Domän, Region | `https://api.mailgun.net` eller `https://api.eu.mailgun.net` |
| Postmark | Server-API-token | `https://api.postmarkapp.com/email` |
| Resend | API-nyckel | `https://api.resend.com/emails` |

Varje e-postmeddelande skickas med sin textdel, och med sina bilder (OneUptimes logotyp, skärmbilder) som infogade bilagor. När en leverantör begränsar hur snabbt du får skicka, eller får ett fel på sin egen sida, försöker OneUptime igen efter den väntetid som leverantören begär; alla andra avvisningar sparas i aviseringsloggarna tillsammans med leverantörens svar.

## Amazon SES

:::steps
### Verifiera avsändaren

I [Amazon SES-konsolen](https://console.aws.amazon.com/ses/) verifierar du, i den region som du ska skicka från, adressen du skickar från eller dess domän under **Identities**. Så länge ditt konto är kvar i SES-sandlådan verifierar du även varje mottagare, eller begär produktionsåtkomst.

### Skapa en åtkomstnyckel

Skapa en IAM-användare för OneUptime med en policy som tillåter `ses:SendEmail` för din identitet, och skapa sedan en åtkomstnyckel för användaren:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "ses:SendEmail",
      "Resource": "arn:aws:ses:us-east-1:123456789012:identity/example.com"
    }
  ]
}
```

En egenvärdad installation på AWS kan hoppa över nyckeln och i stället [logga in med serverns IAM-roll](#logga-in-med-serverns-iam-roll), med samma policy. Även ett projekts konfiguration kan hoppa över den och [logga in med en IAM-roll i ditt AWS-konto](#logga-in-med-en-iam-roll-i-ditt-aws-konto).

### Fyll i steget Amazon SES

Behåll **Åtkomstnyckel** som **Autentiseringstyp** och ange **Åtkomstnyckel-ID**, **Hemlig åtkomstnyckel** och den **Region** där din identitet är verifierad, till exempel `us-east-1`.
:::

### Logga in med serverns IAM-roll

En egenvärdad installation kan skicka sin egen e-post som en IAM-roll, utan att någon åtkomstnyckel lagras i OneUptime: på AWS den roll som AWS ger servern, överallt annars en roll som den loggar in som med IAM Roles Anywhere. Autentiseringsuppgifterna går ut inom några timmar, och OneUptime hämtar nya innan de gör det. Detta gäller bara serverns egen e-post: serverns roll är serverns egen AWS-identitet, inte ett projekts. Ett projekts Amazon SES-konfiguration loggar in med en åtkomstnyckel, eller med [en IAM-roll i ditt AWS-konto](#logga-in-med-en-iam-roll-i-ditt-aws-konto).

Ge rollen policyn ovan och kör sedan OneUptime som den:

:::tabs
@tab Amazon EKS
Med IAM-roller för tjänstkonton skapar du rollen med en förtroendepolicy för klustrets OIDC-leverantör och låter Helm-diagrammet skapa ett tjänstkonto med rollens ARN. OneUptimes app- och worker-poddar körs som det:

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

Med EKS Pod Identity skapar du i stället en Pod Identity-koppling mellan rollen och det tjänstkontot och utelämnar annoteringen.
@tab Amazon ECS
Ange rollen som **Task role** i OneUptimes uppgiftsdefinition.
@tab Amazon EC2
Koppla rollen till instansen som dess instansprofil. Med OneUptime i Docker på instansen höjer du hoppgränsen för instansmetadata till 2, så att containrarna kan nå dem:

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
Utanför AWS, på dina egna servrar eller i ett annat moln, loggar servern in som en roll genom IAM Roles Anywhere, som byter ett X.509-certifikat mot rollens autentiseringsuppgifter. Skapa i IAM Roles Anywhere ett trust anchor för din certifikatutfärdare och en profil för rollen. Lägg sedan AWS hjälpprogram för autentiseringsuppgifter, `aws_signing_helper`, i en mapp tillsammans med certifikatet, dess privata nyckel och en AWS-konfigurationsfil vars profil kör hjälpprogrammet som sin `credential_process`:

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

Med Docker Compose monterar du mappen skrivskyddad och anger filen och profilen i `docker-compose.override.yml`, bredvid `docker-compose.yml`:

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

Med Helm-chartet monterar du konfigurationen, certifikatet och dess nyckel från en Secret med `extraVolumes` och `extraVolumeMounts`, sätter `AWS_CONFIG_FILE` och `AWS_PROFILE` med `extraEnv` och lägger hjälpprogrammet i en image byggd på OneUptimes: en Secret rymmer högst 1 MB. OneUptime kör hjälpprogrammet utan skal, via dess fullständiga sökväg, i högst 30 sekunder och bara från en konfigurationsfil som det inte själv kan ändra: en fil som det skulle kunna skriva i avvisas.
:::

Klicka sedan på **Redigera Amazon SES** i Admin Dashboard, välj **Den här serverns IAM-roll** som **Autentiseringstyp** och ange **Region**. När du sparar tas en åtkomstnyckel som lagrats tidigare bort.

OneUptime letar efter serverns autentiseringsuppgifter där AWS SDK:erna gör det, i den här ordningen: `AWS_ACCESS_KEY_ID` och `AWS_SECRET_ACCESS_KEY` i dess miljö, den AWS-profil som `AWS_PROFILE`, `AWS_CONFIG_FILE` eller `AWS_SHARED_CREDENTIALS_FILE` anger (dess nycklar eller dess `credential_process`), en webbidentitetstoken (`AWS_ROLE_ARN` och `AWS_WEB_IDENTITY_TOKEN_FILE`), slutpunkten för containerautentiseringsuppgifter i Amazon ECS och EKS Pod Identity, och sist instansmetadatatjänsten i EC2 (IMDSv2). Är ingen av de tre satt läser OneUptime ingen AWS-konfigurationsfil.

### Logga in med en IAM-roll i ditt AWS-konto

Ett projekts Amazon SES-konfiguration kan logga in med en IAM-roll i ditt eget AWS-konto, så att ingen nyckel lagras i OneUptime. OneUptime loggar in på rollen med sin egen AWS-identitet och ett externt ID som bara ditt projekts e-post använder, och varje session varar en timme. Ge rollen policyn ovan, och en förtroendepolicy som släpper in OneUptimes AWS-konto med det externa ID:t:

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

Välj **IAM-roll i ditt AWS-konto** som **Autentiseringstyp** i konfigurationens steg **Amazon SES**. Under **Roll-ARN** visar **Konfigurera rollen i AWS** ditt projekts **Externt ID** och den här förtroendepolicyn med OneUptimes konto och ditt ID i, redo att kopiera. Skapa rollen med den, ange dess **Roll-ARN** och **Region**, och klicka sedan på **Skicka test-e-post** på konfigurationens rad. När rollen sparas tas en tidigare lagrad åtkomstnyckel bort.

OneUptime kontrollerar rollen innan det skickar genom den, och loggar aldrig in på:

- En roll vars förtroendepolicy inte kräver ditt projekts externa ID: varje projekt som känner till rollens ARN skulle kunna skicka e-post genom ditt konto. Lägg till villkoret `sts:ExternalId` och skicka ett test-e-postmeddelande, som kontrollerar rollen igen direkt. Kontrollen körs ungefär en gång om dagen och syns i rollens CloudTrail som en `AccessDenied` för `sts:AssumeRole`.
- En roll i OneUptimes eget AWS-konto, vad dess förtroendepolicy än säger. För att skicka serverns egen e-post genom kontot den körs i, använd i stället [serverns IAM-roll](#logga-in-med-serverns-iam-roll).

Det externa ID:t tillhör ditt projekt och är ingen hemlighet. Cloud Connects IAM-roller använder ett annat, så en roll som skapats för det ena används aldrig av det andra. En server utan egen AWS-identitet, varken en åtkomstnyckel för Cloud Connect eller AWS-autentiseringsuppgifter, kan inte logga in på någon roll, och steget säger det.

## SendGrid

Öppna **Settings > API Keys** i SendGrid och skapa en nyckel med åtkomsten **Mail Send**, och verifiera adressen du skickar från (Single Sender Verification) eller dess domän (Domain Authentication). Ange nyckeln som **API-nyckel** i steget **SendGrid**.

## Mailgun

Lägg till och verifiera din sändande domän i Mailgun, till exempel `mg.example.com`, och skapa sedan en sändningsnyckel för den, eller använd ditt kontos API-nyckel. I steget **Mailgun** anger du **API-nyckel** och **Domän** och väljer den **Region** som domänen skapades i: `EU` för en domän i Mailguns EU-region, `US` för alla andra. **E-post från** måste vara en adress på den domänen. En sandlådedomän skickar bara till sina auktoriserade mottagare.

## Postmark

Öppna servern som skickar i Postmark, sedan dess flik **API Tokens**, och kopiera serverns API-token: en kontotoken kan inte skicka. Ange den som **Server-API-token** i steget **Postmark**. **E-post från** måste vara en bekräftad avsändarsignatur, eller en adress på en verifierad domän. Tills Postmark har godkänt ditt konto skickar kontot bara till adresser på din egen domän.

## Resend

Lägg till och verifiera din domän under **Domains** i Resend och skapa sedan en API-nyckel med behörighet att skicka under **API Keys**. Ange den som **API-nyckel** i steget **Resend**, med en adress på din verifierade domän i **E-post från**. Resends egen testdomän skickar bara till din egen adress.

## Ange serverns e-post med miljövariabler

En egenvärdad server som distribueras från kod kan starta och skicka e-post direkt, utan något att ställa in för hand: ange dess e-postinställningar med miljövariabler, från Terraform eller det som annars distribuerar OneUptime. Så snart `GLOBAL_EMAIL_SERVER_TYPE` är angiven skickar servern sin egen e-post så som variablerna beskriver. Inställningarna som är sparade i Admin Dashboard under **Inställningar** och sedan **Notifieringar > E-post** används inte, och den sidan visar dessa skrivskyddat, varje fält med variabeln som anger det. Lämna `GLOBAL_EMAIL_SERVER_TYPE` tom för att i stället ställa in e-post i Admin Dashboard. Projektens SMTP-konfigurationer påverkas inte.

| Variabel | Helm-värde | Vad den innehåller |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` eller `resend`. Först när den är angiven läser OneUptime de andra variablerna |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | Adressen som varje e-postmeddelande kommer från |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | Namnet som varje e-postmeddelande kommer från. Krävs för `custom-smtp` och `sendgrid` |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (även när den är tom), eller `microsoft-graph` för att skicka via Microsoft Graph med OAuth-appen |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | E-postservern, till exempel `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | Dess port, till exempel `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` för att bara skicka över en krypterad anslutning med ett giltigt certifikat, eller `false` (även när den är tom) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (även när den är tom), `oauth` eller `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | Postlådan som det loggas in som, även för `oauth`. Lämna den och lösenordet tomma för att skicka utan att logga in |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`, eller en Secret som anges i `email.existingSecret.name` | Dess lösenord |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (även när den är tom) eller `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | OAuth-appens klient-ID |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`, eller en Secret som anges i `email.existingSecret.name` | Dess klienthemlighet; för `jwt-bearer` dess privata nyckel i PEM-format |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | Dess token-URL |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | Dess scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`, eller en Secret som anges i `email.existingSecret.name` | SendGrids API-nyckel |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (även när den är tom), eller `server-iam-role` för att logga in med serverns IAM-roll |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | Åtkomstnyckelns ID |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`, eller en Secret som anges i `email.existingSecret.name` | Dess hemliga åtkomstnyckel |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | Regionen där din avsändare är verifierad, till exempel `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`, eller en Secret som anges i `email.existingSecret.name` | Mailguns API-nyckel |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | Den sändande domänen, till exempel `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (även när den är tom) eller `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`, eller en Secret som anges i `email.existingSecret.name` | Postmarks server-API-token |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`, eller en Secret som anges i `email.existingSecret.name` | Resends API-nyckel |

Bara de variabler som servertypen läser används: `GLOBAL_EMAIL_SMTP_`-variablerna för `custom-smtp`, och en leverantörs egna för den leverantören. Serverns logg och Admin Dashboard nämner varje annan som är angiven, som oanvänd.

Med Helm anger du dem under `email` i dina values. För att hålla lösenordet eller nyckeln utanför de values som Helm sparar med varje release lägger du det i en egen Secret och anger den Secret i `email.existingSecret.name`. Charten läser det från nyckeln som anges i `email.existingSecret.key`, annars från nyckeln som är uppkallad efter det: `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` eller `resendApiKey`.

```bash
kubectl create secret generic oneuptime-email --namespace oneuptime \
  --from-literal=smtpPassword=YOUR_SMTP_PASSWORD
```

```yaml
email:
  serverType: custom-smtp
  fromEmail: alerts@example.com
  fromName: OneUptime
  smtp:
    host: smtp.example.com
    port: 587
    requireTls: true
    username: alerts@example.com
  existingSecret:
    name: oneuptime-email
```

Charten avvisar andra `email`-värden utan `email.serverType`, inställningar utan det lösenord eller den nyckel de läser, ett lösenord eller en nyckel som anges både i values och i en Secret, och en Secret som inställningarna inte läser något från. Med Terraform anger du samma värden på en `helm_release`, med lösenordet eller nyckeln som ett känsligt värde.

Med Docker Compose anger du `GLOBAL_EMAIL_`-inställningarna i `config.env` och kör sedan `npm run start` för att återskapa containrarna.

OneUptime läser variablerna när den startar. Om någon av dem är fel, till exempel en port som inte är ett tal eller ett saknat lösenord, skickar servern ingen e-post förrän det är åtgärdat; serverns logg, e-postinställningarna i Admin Dashboard och checklistan på `/admin/setup` nämner variabeln. Lösenord och nycklar visas aldrig. För att ändra inställningarna ändrar du variablerna och startar om OneUptime: Admin Dashboard ändrar dem inte.

## Se vad servern har skickat

På en egenvärdad server slutar **Inställningar > Notifieringar > E-post** i Admin Dashboard med kortet **E-postlogg**. Det visar varje e-postmeddelande som servern skickat via sina egna inställningar och som inte hör till något projekt, till exempel en lösenordsåterställning, en inloggningslänk eller en inbjudan, och varje e-postmeddelande den inte kunde skicka, även ett projekts: vem det gick till, när, vad det var och vad e-posttjänsten svarade.

- Slå på **Endast misslyckade e-postmeddelanden** för att bara se de e-postmeddelanden som inte skickades.
- Ett projekts e-postmeddelande som skickades finns i projektets egna loggar, inte här. Ett som skickades via ett projekts egen e-postserver finns aldrig här.
- Loggen sparar aldrig själva meddelandet, eftersom en lösenordsåterställning eller en inloggningslänk släpper in den som har den. En länk i en ämnesrad sparas som `[link]`.
- Bara huvudadministratörer kan läsa den. Varje e-postmeddelande sparas i 30 dagar.

## Läs studsar och spamklagomål

Att en e-posttjänst tar emot ett e-postmeddelande betyder inte att det kommer fram: en brevlåda som tagits bort efter att dess ägare slutat studsar det senare, och en prenumerant som inte längre vill ha e-post från statussidan markerar ett som spam. Peka serverns e-posttjänst mot OneUptime så läser den båda:

- E-postmeddelandets rad i projektets **E-postlogg** går från **Framgång** till **Levererade**, **Studsat**, med vad mottagarens e-postserver svarade, eller **Markerat som spam**.
- En adress som studsade hamnar under **Adresser som e-postservern avvisade** på **Inställningar > Notifieringar > E-post**, och tas bort därifrån när ett e-postmeddelande till den levereras.
- **OneUptime-hälsa > Leverans** räknar varje studs som ett e-postmeddelande som inte levererades, med dess SMTP-svarskod.
- När e-postmeddelandet för ett jourlarm studsar skrivs larmet som inte levererat: jourpolicyn kan då larma sin nästa nivå direkt, och en adress vars senaste larm studsade räknas inte längre som att den når personen. Se [Så larmar nivåerna personer](/docs/on-call/escalation-rules#så-larmar-nivåerna-personer).
- Kortet **Studsar och spamklagomål** på **Inställningar > Notifieringar > E-post** visar andelen studsar och klagomål under de senaste 24 timmarna. OneUptime-hälsa varnar när andelen klagomål passerar 0,1 % eller andelen studsar når 5 % (minst fem studsar), de nivåer där Amazon SES granskar ett konto, och säger att det ska åtgärdas vid 0,5 % och 10 %, där SES kan pausa kontot och all e-post misslyckas.

Bara serverns egen e-posttjänst läses. Ett e-postmeddelande som skickats via ett projekts egen e-postserver, via Microsoft Graph, eller innan det här konfigurerades behåller **Framgång**. Ett e-postmeddelande som e-posttjänsten inte skickade, eller slutade försöka leverera (en full brevlåda, en adress på tjänstens spärrlista), går över till **Fel**, med tjänstens skäl. Det räknas som inte levererat och inte som en studs, och även dess jourlarm skrivs som inte levererat. Så länge e-posttjänsten fortfarande försöker ändras ingenting.

För att konfigurera det kopierar du e-posttjänstens adress från **Händelse-URL:er** på kortet, till exempel `https://oneuptime.example.com/api/notification/email/events/sendgrid`, och sedan:

| E-posttjänst | I e-posttjänsten | Spara under **Redigera e-posthändelser** |
| --- | --- | --- |
| Amazon SES | Skapa ett SNS-ämne och skicka identitetens eller konfigurationsuppsättningens aviseringar om studsar, klagomål och leveranser till det. Välj även **Rejects** i en konfigurationsuppsättning. Spara först dess ARN här och prenumerera sedan adressen på ämnet över HTTPS: OneUptime bekräftar prenumerationen. | Ämnets ARN, i **ARN:er för Amazon SNS-ämnen**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: adressen som Post URL, med Delivered, Bounced, Dropped och Spam Reports, och **Signed Event Webhook Requests** påslaget. | Den **Verification Key** som SendGrid visar. |
| Mailgun | **Sending > Webhooks**: adressen för Delivered Messages, Permanent Failure och Spam Complaints. | **HTTP webhook signing key**. |
| Postmark | Serverns **Webhooks**: adressen med ett eget användarnamn och lösenord i, till exempel `https://name:password@oneuptime.example.com/...`, för Delivery, Bounce och Spam Complaint. | Samma användarnamn och lösenord. |
| Resend | **Webhooks**: adressen, för `email.delivered`, `email.bounced`, `email.suppressed`, `email.failed` och `email.complained`. | Webhookens **Signing Secret**, som börjar med `whsec_`. |

En händelse som inte är signerad med det du sparade avvisas, och det gör även varje händelse från en e-posttjänst där inget är sparat: serverns logg säger varför, en gång i minuten. Mailguns signeringsnyckel, Resends signeringshemlighet och Postmarks lösenord lagras krypterade. SendGrids verifieringsnyckel är en publik nyckel, och ett ämnes ARN är ingen hemlighet.

## Få veta när e-post eller sonderna slutar fungera

När serverns e-post slutar fungera, ingen global sond rapporterar längre, en global sond hamnar efter (dess monitorer kontrolleras, eller dess nätverksenheter avfrågas, mer sällan än inställt), eller App-replikerna slutar ge sonderna deras arbete (de avvisar de flesta av deras förfrågningar om arbete i flera minuter), meddelar OneUptime huvudadministratörerna, och en gång till när allt är i ordning. En server vars sonder alla är anpassade meddelas också om App-replikerna. Välj vart i kortet **Aviseringar om avbrott** under **OneUptime-hälsa** i administratörspanelen:

- **Push till huvudadministratörernas enheter** skickar en push-avisering till varje enhet där en huvudadministratör har loggat in i OneUptime-appen. Den är på tills du stänger av den.
- **Skicka sms till det här numret** skickar ett sms via serverns egna sms-inställningar.
- **Admin-notifierings-e-post** får veta om allt utom e-posten själv.
- När ingen av dessa tar emot ett meddelande, till exempel på en ny server vars push inte når någon enhet än, får varje huvudadministratörs egen e-postadress det, om det inte gäller e-post.

Ett meddelande går aldrig via kanalen som slutade fungera, så ett meddelande om e-post skickas aldrig med e-post, och aldrig via en kanal som servern inte kan skicka genom just nu. Att något fungerar igen meddelas vid OneUptimes nästa kontroll, inom 5 minuter. Varje annan ändring väntar tills en timme har gått sedan det senaste meddelandet om samma sak, och något som förblir trasigt meddelas en gång om dagen, med hur länge. Projektmedlemmar meddelas bara när deras projekt är tillagt under **Larmmål** nedan.

Ett meddelande om App-replikerna nämner dem, säger hur länge de har avvisat sondernas arbete, och hur många sonder. Att de delar ut arbetet igen meddelas först när ingen har avvisat på en halvtimme, så en replik som om och om igen stannar och startar meddelas bara en gång. OneUptime-hälsa i Administratörspanelen visar dem under **Arbetsfördelning till sonder**, med när det började, i din tidszon och i ditt tidsformat.

En [anpassad aviseringskanal](/docs/self-hosted/custom-notification-channels#när-en-kanal-slutar-leverera) som är påslagen och slutar leverera larm meddelas också, **Admin-notifierings-e-post** inräknad, och en gång till när kanalerna levererar igen. Meddelandet nämner kanalen och varför, till exempel HTTP 503, aldrig dess URL.

OneUptime meddelar dem också, på samma sätt, när en global Runner slutar skicka heartbeats. Meddelandet nämner den som gick offline, eller säger hur många som gjorde det, och om runbook-steg fortfarande körs på en annan global Runner. En global Runner räknas som offline när den inte har skickat någon heartbeat på 5 minuter, aldrig för de minuter då OneUptime självt var nere, och som tillbaka när den skickar en heartbeat igen, tidigast 6 minuter efter att den gick offline, så en som om och om igen stannar och startar meddelas en gång. Se [När en global Runner slutar skicka heartbeats](/docs/runbooks/agents#när-en-global-runner-slutar-skicka-heartbeats).

OneUptime meddelar dem också, på samma sätt, när en global sond slutar rapportera medan en annan fortfarande rapporterar, och en gång till när alla rapporterar igen. Meddelandet nämner sonden, säger hur länge den inte har rapporterat och hur många av dess monitorer som ingen annan sond kontrollerar. En global sond räknas som stoppad när den inte har rapporterat på 3 minuter, aldrig för de minuter då OneUptime självt var nere, och var och en nämns en gång när den stannar, sedan en gång om dagen så länge den är stoppad. En som ingen monitor använder och som stannade för mer än 30 dagar sedan meddelas inte alls. OneUptime-hälsa i administratörspanelen nämner var och en, med när den senast rapporterade, i din tidszon och i ditt tidsformat. Se [Felsök en frånkopplad sond](/docs/probe/custom-probe#felsök-en-frånkopplad-sond).

Serverns egna sms, telefonsamtal, push-aviseringar, WhatsApp och Telegram meddelas också när de slutar skickas, aldrig via den som slutade fungera. Ett meddelande om sms eller samtal anger Twilios felkod och vad den betyder.

Serverns egna Slack-app och Microsoft Teams-app meddelas också när någon av dem slutar fungera för alla projekt, till exempel när Slack avvisar Slack-appens klient-ID eller hemlighet, eller när Microsoft Teams-appens klienthemlighet har gått ut. Bara en app som har fungerat tidigare meddelas: en som inte är konfigurerad, bara delvis konfigurerad eller som aldrig har fungerat förblir ett fynd i OneUptime-hälsa. Meddelandet säger vad som stoppade appen, aldrig en hemlighet, och ett annat säger när den fungerar igen. Se [När OneUptime-hälsa säger att Slack-appen inte fungerar](/docs/self-hosted/slack-integration#när-oneuptime-hälsa-säger-att-slack-appen-inte-fungerar) och [När OneUptime-hälsa säger att Microsoft Teams-appen inte fungerar](/docs/self-hosted/microsoft-teams-integration#när-oneuptime-hälsa-säger-att-microsoft-teams-appen-inte-fungerar).

En säkerhetskopiering som misslyckas, eller ingen som gjorts på en vecka, meddelas också, så som **Serverkonfiguration** i administratörspanelen säger det, och det gör även allt annat som OneUptime-hälsa hittar att åtgärda: när två kontroller har sett det, en gång om dagen medan det består, och när det är åtgärdat, med hur länge det varade. När Enterprise Editions schemalagda säkerhetskopior upphör säger meddelandet varför, och när en huvudadministratör har stängt av dem skickas det en gång, inte varje dag. Det som ett e-postmeddelande om kapacitet redan har berättat för varje huvudadministratör skickas inte till dem igen med e-post.

Under sina val listar kortet allt som det meddelar, när det senast gjorde det och vart dess nästa meddelande går. Det säger hur många enheter push når, och varnar när ingen skulle få veta att e-posten slutade fungera. **Skicka test** skickar ett test via varje valt sätt och säger vad vart och ett gjorde.

När OneUptime själv stannar, eller dess PostgreSQL, går ingen avisering om avbrott ut. [Låt den skicka en heartbeat](/docs/self-hosted/monitor-oneuptime#innan-du-börjar) till en annan OneUptime eller till OneUptime Cloud för att få veta det.

### En veckosammanfattning

På måndagsmorgnar, mellan 08:00 och 09:00 enligt serverns tid, får varje huvudadministratör och **Admin-notifierings-e-post** ett e-postmeddelande som sammanfattar veckan i OneUptime-hälsa:

- varje dags hälsopoäng: andelen av dagens kontroller som inte hittade något att åtgärda;
- det som fortfarande pågår, och det som började och upphörde under veckan, det som behöver åtgärdas först och sedan det som har pågått längst: fem av dem, var och en med en länk till sidan där det åtgärdas, och en länk till OneUptime-hälsa för resten;
- det som tar slut inom 30 dagar i sin nuvarande takt, till exempel en ClickHouse-disk eller Valkeys minne;
- en nyare version av OneUptime, när det finns en.

Det skickas bara när det finns något att säga: en vecka där inget pågår, inget började eller upphörde och inget håller på att ta slut skickar ingenting. För att stoppa det stänger du av **Veckovis hälsosammanfattning** på kortet **Aviseringar om avbrott**. Tills en huvudadministratör har valt är det på för en självhostad server och av på OneUptime Cloud.

### Skicka dem någon annanstans också

Under **Larmmål**, nedanför kortet **Aviseringar om avbrott**, lägger du till upp till 10 ställen som varje avisering om avbrott också går till, så att de som tar hand om OneUptime får veta det där de redan arbetar:

- **Webhook**: varje händelse skickas som JSON till URL:en, signerad med en delad hemlighet. Se [En webhooks händelser](#en-webhooks-händelser).
- **Slack** och **Microsoft Teams**: en kanals inkommande webhook, eller URL:en till ett Teams-arbetsflöde som skickar till en kanal. Meddelandet säger det som e-postmeddelandet säger, med länkar till OneUptime-hälsa och till guiden.
- **PagerDuty**: integrationsnyckeln för Events API v2 för en tjänst, i regionen US eller EU. Varje sak öppnar en incident, som löses när saken är över.
- **Opsgenie**: nyckeln till ett teams API-integration, i regionen US eller EU. Varje sak öppnar ett larm, som stängs när saken är över.
- **En annan OneUptime eller OneUptime Cloud**: dess URL och en API-nyckel för det projekt som larm ska öppnas i.
- **Ett projekt på den här servern**.

Ett mål får veta vad som behöver åtgärdas, och när det är över. En varning om att en gräns är nära, till exempel en disk som är 80 % full, går bara till huvudadministratörerna, via e-post.

Välj hellre en annan OneUptime eller OneUptime Cloud än ett projekt på den här servern. När den här servern är nere är ett projekt på den också nere, och det larmar sin jour via den här serverns egen e-post, sms, samtal och push. Så ett projekt på den här servern får aldrig något meddelande om det som skulle hindra det från att larma: den här serverns e-post, sms, samtal, push, WhatsApp, Telegram, Microsoft Teams-app, anpassade aviseringskanaler, bakgrundsarbete, Valkey eller PostgreSQL-anslutningar.

Ett OneUptime-projekt får ett larm för varje sak, med projektets högsta allvarlighetsgrad för larm som inte är arkiverad och etiketten `oneuptime-server`, så att projektets jourregler för larm kan larma den som de anger för den etiketten. Ange en jourpolicys ID för att larma den policyn också. Larmet löses när saken är över. Löser någon det innan dess öppnar nästa påminnelse, senast en dag senare, ett nytt. API-nyckeln för ett projekt i ett annat OneUptime behöver behörigheterna **Projektmedlem** och **Create Label**, den andra för att skapa etiketten.

Ett mål som inte tar emot ett meddelande hindrar inget annat mål från att få det. När ett mål har tagit emot det får huvudadministratörernas egen e-post det inte. Ett meddelande om att saken är löst som ett mål inte tar emot skickas igen 5 minuter senare. **Skicka test** på ett måls rad skickar ett test till det, som löses direkt där det öppnar en incident eller ett larm, och säger om det kom fram och, om inte, vad mottagaren svarade. Det säger också när ett larm fick öppnas utan sin etikett eller utan sin jourpolicy, för att den är arkiverad eller borta. Ett sådant larm kanske inte larmar någon, så huvudadministratörernas egen e-post får också meddelandet.

När du tar bort eller stänger av något som inte fungerar, till exempel en global sond, är saken också över: varje mål löser det som är öppet om den och säger varför. Ingen får veta att det fungerar igen.

#### En webhooks händelser

Varje händelse är en `POST` med JSON:

```json
{
  "event": "opened",
  "findingKey": "clickhouse-disk-default",
  "level": "fix",
  "title": "ClickHouse disk",
  "words": "The disk default is 93% full.",
  "fix": "Give the disk more space, or turn on automatic pruning.",
  "adminUrl": "https://oneuptime.example.com/admin/health/clickhouse",
  "guideUrl": null,
  "server": "oneuptime.example.com",
  "at": "2026-12-05T10:00:00.000Z",
  "openedAt": "2026-12-05T09:50:00.000Z"
}
```

- `event` är `opened`, `reminder` (en gång om dagen medan saken pågår), `cleared` eller `test`.
- `findingKey` namnger saken: ett fynd i OneUptime-hälsa, eller `outage:` och det som slutade fungera, till exempel `outage:email`.
- `level` är `fix` eller `warn`. `fix` säger vad som ska göras, och är tomt när `words` säger det.
- `adminUrl` öppnar sidan där saken åtgärdas, eller OneUptime-hälsa. `guideUrl` öppnar dess guide, eller är `null`.
- Huvudet `X-OneUptime-Event` namnger också händelsen, till exempel `server-alert.opened`.
- Huvudet `X-OneUptime-Signature` är `sha256=` och HMAC-SHA256 av innehållet, i hex, med den delade hemligheten som nyckel. Kontrollera det mot innehållet så som det kom fram innan du agerar på händelsen:

```javascript
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" +
    crypto.createHmac("sha256", secret).update(rawBody).digest("hex");

  return (
    typeof signatureHeader === "string" &&
    signatureHeader.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(signatureHeader), Buffer.from(expected))
  );
}
```

Svara med en 2xx när du har tagit emot händelsen. En mottagare som svarar 429 eller en 5xx får den igen, högst två gånger, efter 1 sekund och sedan 2, eller efter dess `Retry-After` när den anger en, upp till 5 sekunder.

## Felsökning

Ett test-e-postmeddelande som inte går iväg talar om varför. För all annan e-post öppnar du fliken **E-post** under **Projektinställningar > Aviseringar > Aviseringsloggar** och väljer **Visa statusmeddelande** på dess rad.

:::details "Amazon SES needs a verified identity in …"
**E-post från**, eller dess domän, är inte verifierad i den region som anges i konfigurationen, eller så är kontot i SES-sandlådan och mottagaren är inte verifierad. Verifiera den i den regionen, eller begär produktionsåtkomst.
:::

:::details "Amazon SES does not recognize the access key" eller "did not accept the request's signature"
Kontrollera **Åtkomstnyckel-ID**, att nyckeln är aktiv i IAM och att **Hemlig åtkomstnyckel** är den som skapades tillsammans med den. En signatur avvisas också när serverns klocka går fel.
:::

:::details "The access key may not send with Amazon SES"
IAM-användarens policy tillåter inte `ses:SendEmail` för din identitet. Lägg till policyn ovan.
:::

:::details "This server has no AWS credentials"
Servern loggar in med sin IAM-roll, men AWS ger den inga autentiseringsuppgifter. Kör den som rollen, som [Logga in med serverns IAM-roll](#logga-in-med-serverns-iam-roll) visar, och starta sedan om OneUptimes poddar eller uppgifter: en podd får sin rolls inställningar när den startar. I Docker på Amazon EC2 säger meddelandet också när hoppgränsen för instansmetadata är för låg.
:::

:::details "This server's IAM role may not send with Amazon SES" eller "did not let this server assume the role"
Rollens policy tillåter inte `ses:SendEmail` för din identitet: lägg till policyn ovan. Eller, på Amazon EKS, tillåter rollens förtroendepolicy inte `sts:AssumeRoleWithWebIdentity` för klustrets OIDC-leverantör och OneUptimes tjänstkonto.
:::

:::details "This role lets OneUptime sign in without this config's external ID" eller "This role is in this OneUptime's own AWS account"
OneUptime skickar inte genom rollen, som [Logga in med en IAM-roll i ditt AWS-konto](#logga-in-med-en-iam-roll-i-ditt-aws-konto) beskriver. Lägg till villkoret `sts:ExternalId` som konfigurationens **Konfigurera rollen i AWS** visar i rollens förtroendepolicy, eller skapa rollen i ditt eget AWS-konto, och skicka sedan ett test-e-postmeddelande.
:::

:::details "Mailgun has no domain … in its US region"
Domänen finns inte i den region som konfigurationen skickar till. Kontrollera **Domän**, och sätt **Region** till `EU` om domänen skapades där.
:::

:::details "is not a confirmed sender signature in Postmark" eller "is not a verified domain in Resend"
Bekräfta **E-post från** som avsändare, eller verifiera dess domän, i leverantörens kontrollpanel.
:::

:::details "did not accept the API key" eller "did not accept the server API token"
Kontrollera nyckeln i konfigurationen: SendGrids nyckel behöver åtkomsten Mail Send, Mailguns sändningsnyckel fungerar bara för sin egen domän, Postmark behöver serverns token och Resends nyckel behöver behörighet att skicka.
:::

## Nästa steg

:::cards
- [SMTP](/docs/emails/smtp): Skicka i stället via din egen e-postserver eller Microsoft 365.
- [Prenumeranter och meddelanden](/docs/status-pages/subscribers): Skicka e-post till en statussidas prenumeranter via en SMTP-konfiguration i projektet.
:::
