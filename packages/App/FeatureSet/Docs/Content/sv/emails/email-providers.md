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

## Read bounces and spam complaints

A mail service taking an email is not the email arriving: a mailbox deleted after its owner left bounces it later, and a subscriber who no longer wants status page emails marks one as spam. Point the server's mail service at OneUptime and it reads both:

- The email's row in its project's **Email Log** moves from **Success** to **Delivered**, **Bounced**, with what the recipient's mail server answered, or **Marked as Spam**.
- A bounced address joins **Addresses the mail server refused** on **Settings > Notifications > Emails**, and leaves it once an email to it is delivered.
- **OneUptime Health > Delivery** counts each bounce as an email that was not delivered, with its SMTP reply code.
- The **Bounces and Spam Complaints** card on **Settings > Notifications > Emails** shows the last 24 hours' bounce and complaint rates. OneUptime Health warns when the complaint rate passes 0.1% or the bounce rate reaches 5% (at least five bounces), the rates Amazon SES reviews an account at, and says to fix it at 0.5% and 10%, where SES may pause the account and every email fails.

Only the server's own mail service is read. An email sent through a project's own mail server, through Microsoft Graph, or before this was set up keeps **Success**. A soft bounce, such as a full mailbox, is not read: the mail service tries again.

To set it up, copy the mail service's address from **Event URLs** on the card, such as `https://oneuptime.example.com/api/notification/email/events/sendgrid`, then:

| Mail service | In the mail service | Save under **Edit Email Events** |
| --- | --- | --- |
| Amazon SES | Create an SNS topic, and send the identity's or configuration set's bounce, complaint and delivery notifications to it. Save its ARN here first, then subscribe the address to the topic over HTTPS: OneUptime confirms the subscription. | The topic's ARN, in **Amazon SNS Topic ARNs**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: the address as the Post URL, with Delivered, Bounced and Spam Reports, and **Signed Event Webhook Requests** on. | The **Verification Key** SendGrid shows. |
| Mailgun | **Sending > Webhooks**: the address for Delivered Messages, Permanent Failure and Spam Complaints. | The **HTTP webhook signing key**. |
| Postmark | The server's **Webhooks**: the address with a username and password of your own in it, such as `https://name:password@oneuptime.example.com/...`, for Delivery, Bounce and Spam Complaint. | The same username and password. |
| Resend | **Webhooks**: the address, for `email.delivered`, `email.bounced` and `email.complained`. | The webhook's **Signing Secret**, starting with `whsec_`. |

An event that is not signed with what you saved is refused, and so is every event of a mail service with nothing saved: the server's log says why, once a minute. Mailgun's signing key, Resend's signing secret and the Postmark password are stored encrypted. SendGrid's verification key is a public key, and a topic's ARN is not a secret.

## Få veta när e-post eller sonderna slutar fungera

När serverns e-post slutar fungera, ingen global sond rapporterar längre, en global sond hamnar efter (dess monitorer kontrolleras, eller dess nätverksenheter avfrågas, mer sällan än inställt), eller App-replikerna slutar ge sonderna deras arbete (de avvisar de flesta av deras förfrågningar om arbete i flera minuter), meddelar OneUptime huvudadministratörerna, och en gång till när allt är i ordning. En server vars sonder alla är anpassade meddelas också om App-replikerna. Välj vart i kortet **Aviseringar om avbrott** på samma sida:

- **Push till huvudadministratörernas enheter** skickar en push-avisering till varje enhet där en huvudadministratör har loggat in i OneUptime-appen. Den är på tills du stänger av den.
- **Skicka sms till det här numret** skickar ett sms via serverns egna sms-inställningar.
- The **Admin Notification Email** hears about everything but email itself.
- When none of these takes a message, such as on a new server whose push reaches no device yet, each master admin's own email address gets it, unless it is about email.

A message never goes through the channel that stopped, so a message about email never goes by email, and never through a channel the server can't send through right now. A change is told at most once an hour for each, and a thing that stays broken once a day, with for how long. Project members are never told.

Ett meddelande om App-replikerna nämner dem, säger hur länge de har avvisat sondernas arbete, och hur många sonder. Att de delar ut arbetet igen meddelas först när ingen har avvisat på en halvtimme, så en replik som om och om igen stannar och startar meddelas bara en gång. OneUptime-hälsa i Administratörspanelen visar dem under **Arbetsfördelning till sonder**, med när det började, i din tidszon och i ditt tidsformat.

A [custom notification channel](/docs/self-hosted/custom-notification-channels#when-a-channel-stops-delivering) that is on and stops delivering pages is told of too, the **Admin-notifierings-e-post** included, and once more when the channels deliver again. The message names the channel and why, such as HTTP 503, never its URL.

OneUptime tells them too, the same way, when a global Runner stops heartbeating. The message names the one that went offline, or says how many did, and whether runbook steps still run on another global Runner. A global Runner counts as offline once it has not heartbeated for 5 minutes, never for the minutes OneUptime itself was down, and as back once it heartbeats again, 6 minutes after it went offline at the soonest, so one that keeps stopping and starting is told of once. See [When a global Runner stops heartbeating](/docs/runbooks/agents#when-a-global-runner-stops-heartbeating).

OneUptime tells them too, the same way, when a global probe stops reporting while another still reports, and once more when they all report again. The message names the probe, says for how long it has not reported, and how many of its monitors no other probe checks. A global probe counts as stopped once it has not reported for 3 minutes, never for the minutes OneUptime itself was down, and each one is named once when it stops, then once a day while it stays stopped. One that no monitor uses and that stopped more than 30 days ago is not told of at all. OneUptime Health in the Admin Dashboard names each one, with when it last reported, in your time zone and on your clock. See [Diagnosing a Disconnected Probe](/docs/probe/custom-probe#felsök-en-frånkopplad-sond).

The server's own SMS, phone calls, push notifications, WhatsApp and Telegram are told of too when they stop going out, never through the one that stopped. A message about SMS or calls gives Twilio's error code and what it means.

A backup that fails, or none made for a week, is told of too, as **Server Setup** in the Admin Dashboard says it, and so is anything else OneUptime Health finds to fix: once two checks have seen it, once a day while it stays, and once it is fixed, with how long it lasted. What a capacity email already told every master admin is not emailed to them again.

Under its choices, the card lists everything it tells, when it last did, and where its next message goes. It says how many devices push reaches, and warns when nobody would be told that email stopped. **Send Test** sends a test through every way chosen, and says what each did.

### A weekly summary

On Monday mornings, between 08:00 and 09:00 server time, each master admin and the **Admin Notification Email** get one email that sums up the week of OneUptime Health:

- each day's health score: the share of its checks with nothing to fix;
- what is still open, and what opened and cleared in the week, what needs fixing first and then the longest: five of them, each with a link to the page it is fixed on, and a link to OneUptime Health for the rest;
- what runs out within 30 days at its rate, such as a ClickHouse disk or Valkey's memory;
- a newer release of OneUptime, when one is out.

It is sent only when there is something to say: a week with nothing open, nothing that opened or cleared and nothing running out sends nothing. To stop it, turn **Weekly Health Digest** off on the **Outage Notifications** card. Until a master admin chooses, it is on for a self-hosted server and off on OneUptime Cloud.

### Send them somewhere else too

Under **Alert Destinations**, below the **Outage Notifications** card, add up to 10 places every outage notification also goes, so the people who look after OneUptime hear of it where they already work:

- **Webhook**: each event is posted as JSON to the URL, signed with a shared secret. See [A webhook's events](#a-webhooks-events).
- **Slack** and **Microsoft Teams**: a channel's incoming webhook, or the URL of a Teams workflow that posts to one. The message says what the email says, with links to OneUptime Health and to the guide.
- **PagerDuty**: the Events API v2 integration key of a service, in the US or EU region. Each thing opens one incident, resolved when it is over.
- **Opsgenie**: the key of a team's API integration, in the US or EU region. Each thing opens one alert, closed when it is over.
- **Another OneUptime or OneUptime Cloud**: its URL and an API key of the project to open alerts in.
- **A project on this server**.

Prefer another OneUptime or OneUptime Cloud to a project on this server. When this server is down, a project on it is down too, and it pages its on-call through this server's own email, SMS, calls and push. So a project on this server is never sent a message about what would stop it paging: this server's email, SMS, calls, push, WhatsApp, Telegram, custom notification channels, background work, Valkey or PostgreSQL connections.

A OneUptime project gets an alert for each thing, at the project's most severe alert severity, labelled `oneuptime-server`, so the project's alert on-call rules can page whoever they name for that label. Give an on-call policy's ID to page that policy too. The alert is resolved when the thing is over.

A destination that does not take a message keeps no other from getting it. When one destination took it, the master admins' own email does not get it. A resolve that a destination does not take is sent again 5 minutes later. **Send Test** on a destination's row sends it a test, resolved at once where it opens an incident or an alert, and says whether it arrived and, if not, what the receiver answered.

#### A webhook's events

Each event is a `POST` of JSON:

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

- `event` is `opened`, `reminder` (once a day while the thing lasts), `cleared` or `test`.
- `findingKey` names the thing: a finding of OneUptime Health, or `outage:` and what stopped, such as `outage:email`.
- `level` is `fix` or `warn`. `fix` says what to do, and is empty when `words` says it.
- `adminUrl` opens the page where the thing is fixed, or OneUptime Health. `guideUrl` opens its guide, or is `null`.
- The `X-OneUptime-Event` header names the event too, such as `server-alert.opened`.
- The `X-OneUptime-Signature` header is `sha256=` and the HMAC-SHA256 of the body, in hex, keyed with the shared secret. Check it against the body as it arrived before you act on the event:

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

Answer with a 2xx once you have the event. A receiver that answers 429 or a 5xx is sent it again, at most twice, after 1 second and then 2, or after its `Retry-After` when it gives one, up to 5 seconds.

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
