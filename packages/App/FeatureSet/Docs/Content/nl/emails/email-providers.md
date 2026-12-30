# E-mailproviders

Verstuur de e-mail van OneUptime via de HTTPS-API van een e-mailprovider in plaats van via een SMTP-server: Amazon SES, SendGrid, Mailgun, Postmark of Resend. Een project kiest er één voor een SMTP-configuratie, en een zelf gehoste installatie kan al haar eigen e-mail via één ervan versturen. De API wordt via HTTPS op poort 443 bereikt, zodat e-mail ook vertrekt vanuit netwerken die de SMTP-poorten blokkeren, en de sleutel van elke provider wordt versleuteld opgeslagen.

:::cards
- [Amazon SES](#amazon-ses): Een IAM-toegangssleutel, een IAM-rol in uw AWS-account of de eigen IAM-rol van de server, en de regio waarin uw afzender is geverifieerd.
- [SendGrid](#sendgrid): Een API-sleutel met toegang tot Mail Send.
- [Mailgun](#mailgun): Een API-sleutel, het verzenddomein en de regio ervan.
- [Postmark](#postmark): Het API-token van de server.
- [Resend](#resend): Een API-sleutel met verzendtoegang.
- [Omgevingsvariabelen](#de-e-mail-van-de-server-instellen-met-omgevingsvariabelen): Stel de e-mail van een zelf gehoste server in vanuit Helm-values of `config.env`.
- [Problemen oplossen](#problemen-oplossen): Wat de weigering van elke provider betekent.
:::

## Een provider kiezen

:::tabs
@tab Project
Open via **Projectinstellingen > Meldingen > Meldingskanalen** het onderdeel **Meer instellingen** en klik op **SMTP-configuratie aanmaken** in de kaart **Aangepaste SMTP-configuraties**. Vul in de stap **Provider** een **Naam** in en kies de provider. De volgende stap vraagt om de instellingen van die provider, en de stap **Afzender** om de **E-mail van** en de **Van naam**. Zodra de configuratie is opgeslagen, controleert **Test-e-mail verzenden** in haar rij of ze werkt.
@tab Zelf gehoste instantie
Open in het Admin Dashboard **Instellingen** en daarna **Meldingen > E-mails**. Klik in de kaart **E-mailserverinstellingen** op **Server bewerken** en kies de provider als **Type e-mailserver**. Daaronder verschijnt de kaart van de provider, zoals **Amazon SES-instellingen**: klik op de bewerkknop ervan, zoals **Amazon SES bewerken**, en vul de instellingen van de provider en de stap **Afzender** in. Zolang er iets ontbreekt, zegt de kaart wat er ontbreekt, en wordt elke e-mail geweigerd met de instelling die nog moet worden ingevuld. Een server die vanuit code wordt uitgerold, kan ze in plaats daarvan met omgevingsvariabelen instellen: zie [De e-mail van de server instellen met omgevingsvariabelen](#de-e-mail-van-de-server-instellen-met-omgevingsvariabelen).
:::

| Provider | Wat u invult | Waar OneUptime naartoe verstuurt |
| --- | --- | --- |
| Amazon SES | Toegangssleutel-ID, Geheime toegangssleutel, Regio | `https://email.<region>.amazonaws.com` (SES API v2) |
| SendGrid | API-sleutel | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | API-sleutel, Domein, Regio | `https://api.mailgun.net` of `https://api.eu.mailgun.net` |
| Postmark | Server-API-token | `https://api.postmarkapp.com/email` |
| Resend | API-sleutel | `https://api.resend.com/emails` |

Elke e-mail wordt verstuurd met zijn tekstdeel, en met zijn afbeeldingen (het logo van OneUptime, schermafbeeldingen) als inline bijlagen. Als een provider beperkt hoe snel u verstuurt, of als er aan de kant van de provider iets misgaat, probeert OneUptime het opnieuw na de wachttijd waar de provider om vraagt; elke andere weigering wordt in de meldingslogboeken bewaard, met wat de provider zei.

## Amazon SES

:::steps
### De afzender verifiëren

Verifieer in de [Amazon SES-console](https://console.aws.amazon.com/ses/), in de regio waaruit u gaat versturen, onder **Identities** het adres waarvandaan u verstuurt of het domein ervan. Zolang uw account in de SES-sandbox staat, verifieert u ook elke ontvanger, of vraagt u productietoegang aan.

### Een toegangssleutel maken

Maak een IAM-gebruiker voor OneUptime aan met een beleid dat `ses:SendEmail` op uw identiteit toestaat, en maak daarna een toegangssleutel voor die gebruiker:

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

Een zelf gehoste installatie op AWS kan de sleutel overslaan en zich in plaats daarvan [aanmelden met de IAM-rol van de server](#aanmelden-met-de-iam-rol-van-de-server), met hetzelfde beleid. Ook de configuratie van een project kan de sleutel overslaan en [zich aanmelden met een IAM-rol in uw AWS-account](#aanmelden-met-een-iam-rol-in-uw-aws-account).

### De stap Amazon SES invullen

Laat **Toegangssleutel** staan als **Authenticatietype**, vul de **Toegangssleutel-ID** en de **Geheime toegangssleutel** in, en zet de **Regio** op de regio waarin uw identiteit is geverifieerd, zoals `us-east-1`.
:::

### Aanmelden met de IAM-rol van de server

Een zelf gehoste installatie kan haar eigen e-mail verzenden als een IAM-rol, zonder dat er een toegangssleutel in OneUptime wordt opgeslagen: op AWS de rol die AWS de server geeft, overal elders een rol waarbij ze zich aanmeldt met IAM Roles Anywhere. De inloggegevens verlopen binnen enkele uren, en OneUptime haalt nieuwe op voordat dat gebeurt. Dit geldt alleen voor de eigen e-mail van de server: de rol van de server is de eigen AWS-identiteit van de server, niet die van een project. De Amazon SES-configuratie van een project meldt zich aan met een toegangssleutel, of met [een IAM-rol in uw AWS-account](#aanmelden-met-een-iam-rol-in-uw-aws-account).

Geef de rol het beleid hierboven en voer OneUptime daarna uit als die rol:

:::tabs
@tab Amazon EKS
Met IAM-rollen voor serviceaccounts maakt u de rol aan met een vertrouwensbeleid voor de OIDC-provider van uw cluster, en laat u de Helm-chart een serviceaccount maken met de ARN van de rol. De app- en worker-pods van OneUptime draaien als dat account:

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

Met EKS Pod Identity maakt u in plaats daarvan een Pod Identity-koppeling tussen de rol en dat serviceaccount, en laat u de annotatie weg.
@tab Amazon ECS
Stel de rol in als de **Task role** van de taakdefinitie van OneUptime.
@tab Amazon EC2
Koppel de rol aan de instance als haar instanceprofiel. Draait OneUptime in Docker op de instance, verhoog dan de hoplimiet van de instancemetadata naar 2, zodat de containers ze kunnen bereiken:

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
Buiten AWS, op uw eigen servers of in een andere cloud, meldt de server zich als een rol aan via IAM Roles Anywhere, dat een X.509-certificaat inruilt voor de inloggegevens van de rol. Maak in IAM Roles Anywhere een trust anchor voor uw certificeringsinstantie en een profiel voor de rol. Zet daarna de hulptool van AWS voor inloggegevens, `aws_signing_helper`, in een map, samen met het certificaat, de privésleutel ervan en een AWS-configuratiebestand waarvan het profiel de hulptool uitvoert als zijn `credential_process`:

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

Met Docker Compose koppelt u de map alleen-lezen aan en noemt u het bestand en het profiel in `docker-compose.override.yml`, naast `docker-compose.yml`:

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

Met de Helm-chart koppelt u de configuratie, het certificaat en de sleutel ervan aan vanuit een Secret met `extraVolumes` en `extraVolumeMounts`, stelt u `AWS_CONFIG_FILE` en `AWS_PROFILE` in met `extraEnv` en zet u de hulptool in een image dat op dat van OneUptime is gebouwd: een Secret bevat hoogstens 1 MB. OneUptime voert de hulptool uit zonder shell, via zijn volledige pad, hoogstens 30 seconden lang en alleen vanuit een configuratiebestand dat het zelf niet kan wijzigen: een bestand waarin het zou kunnen schrijven, wordt geweigerd.
:::

Klik daarna in het Admin Dashboard op **Amazon SES bewerken**, kies **IAM-rol van deze server** als **Authenticatietype** en vul de **Regio** in. Bij het opslaan wordt een eerder opgeslagen toegangssleutel verwijderd.

OneUptime zoekt de inloggegevens van de server waar de AWS SDK's ze zoeken, in deze volgorde: `AWS_ACCESS_KEY_ID` en `AWS_SECRET_ACCESS_KEY` in zijn omgeving, het AWS-profiel dat `AWS_PROFILE`, `AWS_CONFIG_FILE` of `AWS_SHARED_CREDENTIALS_FILE` noemt (de sleutels ervan, of de `credential_process` ervan), een webidentiteitstoken (`AWS_ROLE_ARN` en `AWS_WEB_IDENTITY_TOKEN_FILE`), het endpoint voor containerinloggegevens van Amazon ECS en EKS Pod Identity, en daarna de instancemetadataservice van EC2 (IMDSv2). Is geen van de drie ingesteld, dan leest OneUptime geen enkel AWS-configuratiebestand.

### Aanmelden met een IAM-rol in uw AWS-account

De Amazon SES-configuratie van een project kan zich aanmelden met een IAM-rol in uw eigen AWS-account, zodat er geen sleutel in OneUptime wordt opgeslagen. OneUptime meldt zich bij de rol aan met zijn eigen AWS-identiteit en een externe ID die alleen de e-mail van uw project gebruikt, en elke sessie duurt een uur. Geef de rol het beleid hierboven, en een vertrouwensbeleid dat het AWS-account van OneUptime binnenlaat met die externe ID:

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

Kies in de stap **Amazon SES** van de configuratie **IAM-rol in uw AWS-account** als **Authenticatietype**. Onder de **Rol-ARN** toont **De rol in AWS instellen** de **Externe ID** van uw project en dit vertrouwensbeleid met het account van OneUptime en uw ID erin, klaar om te kopiëren. Maak de rol daarmee, vul de **Rol-ARN** ervan en de **Regio** in, en klik daarna in de rij van de configuratie op **Test-e-mail verzenden**. Bij het opslaan van de rol wordt een eerder opgeslagen toegangssleutel verwijderd.

OneUptime controleert de rol voordat het via de rol verzendt, en meldt zich nooit aan bij:

- Een rol waarvan het vertrouwensbeleid de externe ID van uw project niet vereist: elk project dat de ARN ervan kent, zou via uw account e-mail kunnen verzenden. Voeg de voorwaarde `sts:ExternalId` toe en verzend een test-e-mail, die de rol meteen opnieuw controleert. De controle loopt ongeveer één keer per dag, en verschijnt in de CloudTrail van de rol als een `AccessDenied` voor `sts:AssumeRole`.
- Een rol in het eigen AWS-account van OneUptime, wat het vertrouwensbeleid ervan ook zegt. Gebruik in plaats daarvan [de IAM-rol van de server](#aanmelden-met-de-iam-rol-van-de-server) om de eigen e-mail van de server te verzenden via het account waarin hij draait.

De externe ID is van uw project, en is geen geheim. De IAM-rollen van Cloud Connect gebruiken een andere, dus een rol die voor het ene is gemaakt, wordt nooit door het andere gebruikt. Een server zonder eigen AWS-identiteit, dus zonder toegangssleutel voor Cloud Connect en zonder AWS-inloggegevens, kan zich bij geen enkele rol aanmelden, en de stap zegt dat.

## SendGrid

Open in SendGrid **Settings > API Keys**, maak een sleutel aan met toegang tot **Mail Send**, en verifieer het adres waarvandaan u verstuurt (Single Sender Verification) of het domein ervan (Domain Authentication). Vul de sleutel in als **API-sleutel** in de stap **SendGrid**.

## Mailgun

Voeg in Mailgun uw verzenddomein toe, zoals `mg.example.com`, en verifieer het. Maak daarna een verzendsleutel voor dat domein aan, of gebruik de API-sleutel van uw account. Vul in de stap **Mailgun** de **API-sleutel** en het **Domein** in, en kies de **Regio** waarin het domein is aangemaakt: `EU` voor een domein in de EU-regio van Mailgun, `US` voor de andere. De **E-mail van** moet een adres in dat domein zijn. Een sandboxdomein verstuurt alleen naar zijn geautoriseerde ontvangers.

## Postmark

Open in Postmark de server die verstuurt, daarna het tabblad **API Tokens** ervan, en kopieer het server-API-token: met een accounttoken kunt u niet versturen. Vul het in als **Server-API-token** in de stap **Postmark**. De **E-mail van** moet een bevestigde afzenderhandtekening zijn, of een adres in een geverifieerd domein. Totdat Postmark uw account goedkeurt, verstuurt het alleen naar adressen in uw eigen domein.

## Resend

Voeg in Resend onder **Domains** uw domein toe en verifieer het, en maak daarna onder **API Keys** een API-sleutel met verzendtoegang aan. Vul die in als **API-sleutel** in de stap **Resend**, met een **E-mail van** in uw geverifieerde domein. Het eigen testdomein van Resend verstuurt alleen naar uw eigen adres.

## De e-mail van de server instellen met omgevingsvariabelen

Een zelf gehoste server die vanuit code wordt uitgerold, kan meteen e-mail versturen, zonder iets met de hand in te stellen: stel de e-mailinstellingen in met omgevingsvariabelen, vanuit Terraform of waarmee u OneUptime verder uitrolt. Zodra `GLOBAL_EMAIL_SERVER_TYPE` is ingesteld, verstuurt de server zijn eigen e-mail zoals de variabelen beschrijven. De instellingen die in het Admin Dashboard onder **Instellingen** en daarna **Meldingen > E-mails** zijn opgeslagen, worden niet gebruikt, en die pagina toont deze alleen-lezen, elk veld met de variabele die het instelt. Laat `GLOBAL_EMAIL_SERVER_TYPE` leeg om e-mail in plaats daarvan in het Admin Dashboard in te stellen. De SMTP-configuraties van projecten veranderen niet.

| Variabele | Helm-waarde | Wat erin staat |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` of `resend`. Pas als die is ingesteld, leest OneUptime de andere variabelen |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | Het adres waar elke e-mail vandaan komt |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | De naam waarmee elke e-mail wordt verstuurd. Verplicht voor `custom-smtp` en `sendgrid` |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (ook als die leeg is), of `microsoft-graph` om via Microsoft Graph te versturen met de OAuth-app |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | De mailserver, zoals `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | De poort ervan, zoals `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` om alleen te versturen via een versleutelde verbinding met een geldig certificaat, of `false` (ook als die leeg is) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (ook als die leeg is), `oauth` of `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | De mailbox waarmee wordt aangemeld, ook voor `oauth`. Laat deze en het wachtwoord leeg om zonder aanmelden te versturen |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`, of een Secret die in `email.existingSecret.name` is genoemd | Het wachtwoord ervan |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (ook als die leeg is) of `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | De client-ID van de OAuth-app |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`, of een Secret die in `email.existingSecret.name` is genoemd | Het clientgeheim ervan; voor `jwt-bearer` de privésleutel in PEM-indeling |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | De token-URL ervan |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | De scope ervan |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`, of een Secret die in `email.existingSecret.name` is genoemd | De API-sleutel van SendGrid |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (ook als die leeg is), of `server-iam-role` om aan te melden met de IAM-rol van de server |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | De ID van de toegangssleutel |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`, of een Secret die in `email.existingSecret.name` is genoemd | De geheime toegangssleutel ervan |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | De regio waarin uw afzender is geverifieerd, zoals `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`, of een Secret die in `email.existingSecret.name` is genoemd | De API-sleutel van Mailgun |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | Het verzenddomein, zoals `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (ook als die leeg is) of `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`, of een Secret die in `email.existingSecret.name` is genoemd | Het server-API-token van Postmark |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`, of een Secret die in `email.existingSecret.name` is genoemd | De API-sleutel van Resend |

Alleen de variabelen die het servertype leest, worden gebruikt: de `GLOBAL_EMAIL_SMTP_`-variabelen voor `custom-smtp`, en de eigen variabelen van een provider voor die provider. Het log van de server en het Admin Dashboard noemen elke andere die is ingesteld, als ongebruikt.

Met Helm stelt u ze in onder `email` in uw values. Om het wachtwoord of de sleutel buiten de values te houden die Helm bij elke release opslaat, zet u het in een eigen Secret en noemt u die Secret in `email.existingSecret.name`. De chart leest het uit de sleutel die in `email.existingSecret.key` is genoemd, anders uit de sleutel die ernaar is genoemd: `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` of `resendApiKey`.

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

De chart weigert andere `email`-waarden zonder `email.serverType`, instellingen zonder het wachtwoord of de sleutel die ze lezen, een wachtwoord of sleutel dat zowel in de values als in een Secret staat, en een Secret waaruit de instellingen niets lezen. Met Terraform stelt u dezelfde waarden in op een `helm_release`, het wachtwoord of de sleutel als gevoelige waarde.

Met Docker Compose stelt u de `GLOBAL_EMAIL_`-instellingen in `config.env` in en voert u daarna `npm run start` uit om de containers opnieuw te maken.

OneUptime leest de variabelen bij het opstarten. Is er een onjuist, zoals een poort die geen getal is of een ontbrekend wachtwoord, dan verstuurt de server geen e-mail totdat dat is opgelost; het log van de server, de e-mailinstellingen in het Admin Dashboard en de checklist op `/admin/setup` noemen de variabele. Wachtwoorden en sleutels worden nooit getoond. Wijzig de variabelen en herstart OneUptime om de instellingen te wijzigen: het Admin Dashboard wijzigt ze niet.

## Zien wat de server heeft verstuurd

Op een zelf gehoste server eindigt **Instellingen > Meldingen > E-mails** in het Admin Dashboard met de kaart **E-maillogboek**. Die toont elke e-mail die de server via zijn eigen instellingen verstuurde en die bij geen project hoort, zoals een wachtwoordherstel, een inloglink of een uitnodiging, en elke e-mail die hij niet kon versturen, ook die van een project: naar wie hij ging, wanneer, wat het was en wat de maildienst antwoordde.

- Zet **Alleen mislukte e-mails** aan om alleen de e-mails te zien die niet verstuurd zijn.
- Een verstuurde e-mail van een project staat in de eigen logboeken van dat project, niet hier. Een e-mail via de eigen mailserver van een project staat hier nooit.
- Het logboek bewaart nooit het bericht zelf, want een wachtwoordherstel of een inloglink laat iedereen binnen die hem heeft. Een link in een onderwerp wordt bewaard als `[link]`.
- Alleen hoofdbeheerders kunnen het lezen. Elke e-mail wordt 30 dagen bewaard.

## Bounces en spamklachten lezen

Dat een maildienst een e-mail aanneemt, betekent niet dat de e-mail aankomt: een mailbox die is verwijderd nadat de eigenaar vertrok, stuurt hem later terug, en een abonnee die geen statuspagina-e-mails meer wil, markeert er een als spam. Laat de maildienst van de server naar OneUptime wijzen, en OneUptime leest beide:

- De rij van de e-mail in het **E-maillogboek** van het project gaat van **Succes** naar **Afgeleverd**, **Onbestelbaar**, met wat de mailserver van de ontvanger antwoordde, of **Als spam gemarkeerd**.
- Een onbestelbaar adres komt bij **Adressen die de mailserver weigerde** op **Instellingen > Meldingen > E-mails**, en verdwijnt daar zodra een e-mail ernaartoe is afgeleverd.
- **OneUptime-gezondheid > Bezorging** telt elke bounce als een e-mail die niet is afgeleverd, met de SMTP-antwoordcode ervan.
- Komt de e-mail van een bereikbaarheidsoproep als bounce terug, dan wordt de oproep als niet afgeleverd vastgelegd: het bereikbaarheidsbeleid kan dan meteen zijn volgende niveau oproepen, en een adres waarvan de laatste oproepen als bounce terugkwamen, telt niet meer als een manier om de persoon te bereiken. Zie [Hoe de niveaus mensen oproepen](/docs/on-call/escalation-rules#hoe-de-niveaus-mensen-oproepen).
- De kaart **Bounces en spamklachten** op **Instellingen > Meldingen > E-mails** toont het bounce- en klachtenpercentage van de afgelopen 24 uur. OneUptime-gezondheid waarschuwt wanneer het klachtenpercentage boven 0,1% komt of het bouncepercentage 5% bereikt (minstens vijf bounces), de percentages waarbij Amazon SES een account beoordeelt, en zegt dat u het moet oplossen bij 0,5% en 10%, waar SES het account kan pauzeren en elke e-mail mislukt.

Alleen de eigen maildienst van de server wordt gelezen. Een e-mail die is verstuurd via de eigen mailserver van een project, via Microsoft Graph, of voordat dit was ingesteld, houdt **Succes**. Een e-mail die de maildienst niet heeft verstuurd, of niet langer probeert af te leveren (een volle mailbox, een adres op de blokkeerlijst van de dienst), gaat naar **Fout**, met de reden van de dienst. Hij telt als niet afgeleverd en niet als bounce, en ook de bereikbaarheidsoproep ervan wordt als niet afgeleverd vastgelegd. Zolang de maildienst het nog probeert, verandert er niets.

Om het in te stellen, kopieert u het adres van de maildienst uit **Gebeurtenis-URL's** op de kaart, zoals `https://oneuptime.example.com/api/notification/email/events/sendgrid`, en daarna:

| Maildienst | In de maildienst | Opslaan onder **E-mailgebeurtenissen bewerken** |
| --- | --- | --- |
| Amazon SES | Maak een SNS-topic aan en stuur de meldingen over bounces, klachten en afleveringen van de identiteit of de configuratieset ernaartoe. Kies in een configuratieset ook **Rejects**. Sla eerst de ARN ervan hier op en abonneer daarna het adres via HTTPS op het topic: OneUptime bevestigt het abonnement. | De ARN van het topic, in **ARN's van Amazon SNS-topics**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: het adres als de Post URL, met Delivered, Bounced, Dropped en Spam Reports, en **Signed Event Webhook Requests** aan. | De **Verification Key** die SendGrid toont. |
| Mailgun | **Sending > Webhooks**: het adres voor Delivered Messages, Permanent Failure en Spam Complaints. | De **HTTP webhook signing key**. |
| Postmark | De **Webhooks** van de server: het adres met een eigen gebruikersnaam en wachtwoord erin, zoals `https://name:password@oneuptime.example.com/...`, voor Delivery, Bounce en Spam Complaint. | Dezelfde gebruikersnaam en hetzelfde wachtwoord. |
| Resend | **Webhooks**: het adres, voor `email.delivered`, `email.bounced`, `email.suppressed`, `email.failed` en `email.complained`. | Het **Signing Secret** van de webhook, dat begint met `whsec_`. |

Een gebeurtenis die niet is ondertekend met wat u hebt opgeslagen, wordt geweigerd, net als elke gebeurtenis van een maildienst waarvoor niets is opgeslagen: het log van de server zegt waarom, één keer per minuut. De ondertekeningssleutel van Mailgun, het ondertekeningsgeheim van Resend en het wachtwoord van Postmark worden versleuteld opgeslagen. De verificatiesleutel van SendGrid is een openbare sleutel, en de ARN van een topic is geen geheim.

## Bericht krijgen als e-mail of de sondes stoppen

Als de e-mail van de server niet meer werkt, geen enkele globale sonde meer rapporteert, een globale sonde achterloopt (haar monitoren worden minder vaak gecontroleerd, of haar netwerkapparaten minder vaak bevraagd, dan ingesteld), of de App-replica's de sondes hun werk niet meer geven (ze weigeren minutenlang de meeste werkverzoeken van sondes), krijgen de hoofdbeheerders bericht van OneUptime, en nog een keer zodra alles weer goed is. Een server waarvan alle sondes aangepaste sondes zijn, krijgt ook bericht over de App-replica's. Kies waarheen in de kaart **Storingsmeldingen** onder **OneUptime-gezondheid** in het Admin Dashboard:

- **Push naar de apparaten van hoofdbeheerders** stuurt een pushmelding naar elk apparaat waarop een hoofdbeheerder in de OneUptime-app is aangemeld. Die staat aan tot u hem uitzet.
- **Sms naar dit nummer** stuurt een sms via de eigen sms-instellingen van de server.
- De **Admin-meldings-e-mail** krijgt bericht over alles behalve over e-mail zelf.
- Neemt geen van deze een bericht aan, zoals op een nieuwe server waarvan push nog geen enkel apparaat bereikt, dan krijgt het eigen e-mailadres van elke hoofdbeheerder het, tenzij het over e-mail gaat.

Een bericht gaat nooit via het kanaal dat is gestopt, dus een bericht over e-mail gaat nooit per e-mail, en nooit via een kanaal waarlangs de server op dat moment niet kan versturen. Dat iets weer werkt, wordt bij de volgende controle van OneUptime gemeld, binnen 5 minuten. Elke andere verandering wacht tot een uur na het laatste bericht over hetzelfde onderwerp, en iets wat kapot blijft, wordt één keer per dag gemeld, met hoe lang al. Projectleden krijgen alleen bericht wanneer hun project hieronder onder **Waarschuwingsbestemmingen** is toegevoegd.

Een bericht over de App-replica's noemt ze, zegt hoe lang ze de sondes hun werk al weigeren, en hoeveel sondes. Dat ze het werk weer uitdelen, wordt pas gemeld als er een halfuur lang geen enkele meer heeft geweigerd, zodat een replica die steeds stopt en weer begint maar één keer wordt gemeld. OneUptime-gezondheid in het Admin-dashboard toont ze onder **Werkverdeling aan sondes**, met wanneer het begon, in uw tijdzone en in uw tijdnotatie.

Ook een [aangepast meldingskanaal](/docs/self-hosted/custom-notification-channels#wanneer-een-kanaal-niet-meer-aflevert) dat aan staat en geen oproepen meer aflevert, wordt gemeld, ook aan de **Admin-meldings-e-mail**, en nog eens wanneer de kanalen weer afleveren. Het bericht noemt het kanaal en waarom, zoals HTTP 503, nooit de URL ervan.

OneUptime meldt het hun ook, op dezelfde manier, wanneer een globale Runner geen heartbeats meer stuurt. Het bericht noemt de Runner die offline ging, of zegt hoeveel het er waren, en of runbookstappen nog op een andere globale Runner draaien. Een globale Runner telt als offline zodra hij 5 minuten geen heartbeat heeft gestuurd, nooit voor de minuten dat OneUptime zelf onbereikbaar was, en weer als terug zodra hij opnieuw een heartbeat stuurt, op zijn vroegst 6 minuten nadat hij offline ging, zodat een Runner die steeds stopt en weer start één keer wordt gemeld. Zie [Wanneer een globale Runner geen heartbeats meer stuurt](/docs/runbooks/agents#wanneer-een-globale-runner-geen-heartbeats-meer-stuurt).

OneUptime meldt het hun ook, op dezelfde manier, wanneer een globale sonde niet meer rapporteert terwijl een andere nog wel rapporteert, en nog een keer wanneer ze allemaal weer rapporteren. Het bericht noemt de sonde, zegt hoe lang ze niet heeft gerapporteerd, en hoeveel van haar monitoren door geen andere sonde worden gecontroleerd. Een globale sonde telt als gestopt zodra ze 3 minuten niet heeft gerapporteerd, nooit voor de minuten dat OneUptime zelf onbereikbaar was, en elke sonde wordt één keer gemeld wanneer ze stopt, en daarna één keer per dag zolang ze gestopt blijft. Een sonde die geen monitor gebruikt en die meer dan 30 dagen geleden stopte, wordt helemaal niet gemeld. OneUptime-gezondheid in het Admin Dashboard noemt elke sonde, met wanneer ze voor het laatst rapporteerde, in uw tijdzone en in uw tijdnotatie. Zie [Een verbroken sonde onderzoeken](/docs/probe/custom-probe#een-verbroken-sonde-onderzoeken).

Ook de eigen sms, telefoonoproepen, pushmeldingen, WhatsApp en Telegram van de server worden gemeld wanneer ze niet meer worden verstuurd, nooit via het kanaal dat stopte. Een bericht over sms of oproepen geeft de foutcode van Twilio en wat die betekent.

Ook de eigen Slack-app en Microsoft Teams-app van de server worden gemeld wanneer een van beide voor geen enkel project meer werkt, bijvoorbeeld wanneer Slack de client-ID of het clientgeheim van de Slack-app weigert, of het clientgeheim van de Microsoft Teams-app is verlopen. Alleen een app die eerder werkte, wordt gemeld: een app die niet is ingesteld, maar deels is ingesteld of nooit heeft gewerkt, blijft een bevinding in OneUptime-gezondheid. Het bericht zegt wat de app stopte, nooit een geheim, en een volgend bericht zegt wanneer die weer werkt. Zie [Wanneer OneUptime-gezondheid zegt dat de Slack-app niet werkt](/docs/self-hosted/slack-integration#wanneer-oneuptime-gezondheid-zegt-dat-de-slack-app-niet-werkt) en [Wanneer OneUptime-gezondheid zegt dat de Microsoft Teams-app niet werkt](/docs/self-hosted/microsoft-teams-integration#wanneer-oneuptime-gezondheid-zegt-dat-de-microsoft-teams-app-niet-werkt).

Een back-up die mislukt, of een week zonder back-up, wordt ook gemeld, zoals **Serverinstelling** in het Admin Dashboard het zegt, en net zo alles wat OneUptime-gezondheid verder te verhelpen vindt: zodra twee controles het hebben gezien, één keer per dag zolang het blijft, en zodra het is opgelost, met hoe lang het duurde. Als de geplande back-ups van de Enterprise Edition stoppen, zegt het bericht waarom, en als een hoofdbeheerder ze heeft uitgeschakeld, wordt het één keer verzonden, niet elke dag. Wat een capaciteitsmail al aan elke hoofdbeheerder heeft gemeld, wordt hun niet nog eens gemaild.

Onder de keuzes somt de kaart alles op wat ze meldt, wanneer ze dat voor het laatst deed, en waar haar volgende bericht heen gaat. Ze zegt hoeveel apparaten push bereikt, en waarschuwt wanneer niemand zou horen dat e-mail is gestopt. **Test verzenden** stuurt een test via elke gekozen weg, en zegt wat elke weg deed.

Wanneer OneUptime zelf stopt, of de PostgreSQL ervan, gaat er geen storingsmelding uit. [Laat het een heartbeat sturen](/docs/self-hosted/monitor-oneuptime#voordat-u-begint) naar een andere OneUptime of naar OneUptime Cloud om dat te horen.

### Een wekelijks overzicht

Op maandagochtend, tussen 08:00 en 09:00 servertijd, krijgen elke hoofdbeheerder en de **Admin-meldings-e-mail** één e-mail die de week van OneUptime-gezondheid samenvat:

- de gezondheidsscore van elke dag: het aandeel van de controles van die dag waarbij niets te verhelpen was;
- wat nog openstaat, en wat in de week werd geopend en opgelost, eerst wat moet worden verholpen en daarna wat het langst duurde: vijf ervan, elk met een link naar de pagina waarop het wordt verholpen, en een link naar OneUptime-gezondheid voor de rest;
- wat in het huidige tempo binnen 30 dagen opraakt, zoals een ClickHouse-schijf of het geheugen van Valkey;
- een nieuwere release van OneUptime, als die er is.

Deze e-mail wordt alleen verstuurd als er iets te melden is: een week waarin niets openstaat, niets werd geopend of opgelost en niets opraakt, verstuurt niets. Om hem te stoppen, zet u **Wekelijks gezondheidsoverzicht** uit op de kaart **Storingsmeldingen**. Zolang geen hoofdbeheerder een keuze maakt, staat het overzicht aan op een zelf gehoste server en uit op OneUptime Cloud.

### Ook ergens anders naartoe sturen

Voeg onder **Waarschuwingsbestemmingen**, onder de kaart **Storingsmeldingen**, tot 10 plekken toe waar elke storingsmelding ook naartoe gaat, zodat de mensen die OneUptime beheren het horen waar ze al werken:

- **Webhook**: elke gebeurtenis wordt als JSON naar de URL gepost, ondertekend met een gedeeld geheim. Zie [De gebeurtenissen van een webhook](#de-gebeurtenissen-van-een-webhook).
- **Slack** en **Microsoft Teams**: de inkomende webhook van een kanaal, of de URL van een Teams-workflow die in een kanaal post. Het bericht zegt wat de e-mail zegt, met links naar OneUptime-gezondheid en naar de handleiding.
- **PagerDuty**: de integratiesleutel voor Events API v2 van een service, in de regio US of EU. Elk probleem opent één incident, dat wordt opgelost wanneer het voorbij is.
- **Opsgenie**: de sleutel van een API-integratie van een team, in de regio US of EU. Elk probleem opent één waarschuwing, die wordt gesloten wanneer het voorbij is.
- **Een andere OneUptime of OneUptime Cloud**: de URL ervan en een API-sleutel van het project waarin waarschuwingen worden geopend.
- **Een project op deze server**.

Een bestemming hoort wat er moet worden opgelost, en wanneer het voorbij is. Een waarschuwing dat een limiet dichtbij is, zoals een schijf die 80% vol is, gaat alleen naar de hoofdbeheerders, per e-mail.

Kies liever een andere OneUptime of OneUptime Cloud dan een project op deze server. Ligt deze server eruit, dan ligt een project erop ook plat, en dat roept zijn bereikbaarheidsdienst op via de eigen e-mail, sms, oproepen en push van deze server. Een project op deze server krijgt dus nooit een bericht over wat het oproepen zou stoppen: de e-mail, sms, oproepen, push, WhatsApp, Telegram, Microsoft Teams-app, aangepaste meldingskanalen, het achtergrondwerk en de Valkey- of PostgreSQL-verbindingen van deze server.

Een OneUptime-project krijgt voor elk probleem een waarschuwing, met de zwaarste niet-gearchiveerde waarschuwingsernst van het project en het label `oneuptime-server`, zodat de bereikbaarheidsregels voor waarschuwingen van het project kunnen oproepen wie ze voor dat label noemen. Geef de ID van een bereikbaarheidsbeleid op om ook dat beleid op te roepen. De waarschuwing wordt opgelost wanneer het probleem voorbij is. Lost iemand die eerder op, dan opent de volgende herinnering, uiterlijk een dag later, een nieuwe. De API-sleutel van een project in een andere OneUptime heeft de machtigingen **Projectlid** en **Create Label** nodig, de tweede om het label te maken.

Neemt een bestemming een bericht niet aan, dan krijgen de andere het toch. Heeft één bestemming het aangenomen, dan gaat het niet naar het eigen e-mailadres van de hoofdbeheerders. Een bericht dat iets is opgelost en dat een bestemming niet aanneemt, wordt 5 minuten later opnieuw verstuurd. **Test verzenden** in de rij van een bestemming stuurt die een test, die meteen wordt opgelost waar die een incident of een waarschuwing opent, en zegt of die aankwam en, zo niet, wat de ontvanger antwoordde. Ook staat er wanneer een waarschuwing zonder haar label of zonder haar bereikbaarheidsbeleid moest worden geopend, omdat dat gearchiveerd of verdwenen is. Zo'n waarschuwing roept misschien niemand op, dus krijgt ook het eigen e-mailadres van de hoofdbeheerders het bericht.

Verwijdert u iets dat niet meer werkt of zet u het uit, zoals een globale sonde, dan is het probleem ook voorbij: elke bestemming lost op wat daarover openstaat en zegt waarom. Niemand krijgt te horen dat het weer werkt.

#### De gebeurtenissen van een webhook

Elke gebeurtenis is een `POST` van JSON:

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

- `event` is `opened`, `reminder` (één keer per dag zolang het probleem duurt), `cleared` of `test`.
- `findingKey` noemt het probleem: een bevinding van OneUptime-gezondheid, of `outage:` en wat er stopte, zoals `outage:email`.
- `level` is `fix` of `warn`. `fix` zegt wat u moet doen, en is leeg wanneer `words` het al zegt.
- `adminUrl` opent de pagina waarop het probleem wordt verholpen, of OneUptime-gezondheid. `guideUrl` opent de handleiding ervan, of is `null`.
- De header `X-OneUptime-Event` noemt ook de gebeurtenis, zoals `server-alert.opened`.
- De header `X-OneUptime-Signature` is `sha256=` en de HMAC-SHA256 van de body, in hex, met het gedeelde geheim als sleutel. Controleer hem tegen de body zoals die aankwam, voordat u op de gebeurtenis reageert:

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

Antwoord met een 2xx zodra u de gebeurtenis hebt. Een ontvanger die met 429 of een 5xx antwoordt, krijgt haar opnieuw, hoogstens twee keer, na 1 seconde en daarna na 2, of na de `Retry-After` die hij meegeeft, tot 5 seconden.

## Problemen oplossen

Een testmail die niet wordt verzonden, zegt waarom. Open voor elke andere e-mail het tabblad **E-mail** van **Projectinstellingen > Meldingen > Meldingslogboeken** en kies **Statusbericht bekijken** in de rij ervan.

:::details "Amazon SES needs a verified identity in …"
De **E-mail van**, of het domein ervan, is niet geverifieerd in de regio die in de configuratie is ingesteld, of het account staat in de SES-sandbox en de ontvanger is niet geverifieerd. Verifieer het adres in die regio, of vraag productietoegang aan.
:::

:::details "Amazon SES does not recognize the access key" of "did not accept the request's signature"
Controleer de **Toegangssleutel-ID**, of de sleutel in IAM actief is en of de **Geheime toegangssleutel** samen met die sleutel is aangemaakt. Een handtekening wordt ook geweigerd als de klok van de server niet goed staat.
:::

:::details "The access key may not send with Amazon SES"
Het beleid van de IAM-gebruiker staat `ses:SendEmail` op uw identiteit niet toe. Voeg het beleid hierboven toe.
:::

:::details "This server has no AWS credentials"
De server meldt zich aan met zijn IAM-rol, maar AWS geeft hem geen inloggegevens. Voer hem uit als de rol, zoals [Aanmelden met de IAM-rol van de server](#aanmelden-met-de-iam-rol-van-de-server) laat zien, en start daarna de pods of taken van OneUptime opnieuw: een pod krijgt de instellingen van zijn rol wanneer hij start. In Docker op Amazon EC2 zegt de melding ook wanneer de hoplimiet van de instancemetadata te laag is.
:::

:::details "This server's IAM role may not send with Amazon SES" of "did not let this server assume the role"
Het beleid van de rol staat `ses:SendEmail` op uw identiteit niet toe: voeg het beleid hierboven toe. Of, op Amazon EKS, het vertrouwensbeleid van de rol staat `sts:AssumeRoleWithWebIdentity` niet toe voor de OIDC-provider van uw cluster en het serviceaccount van OneUptime.
:::

:::details "Deze rol laat OneUptime zich aanmelden zonder de externe ID van deze configuratie" of "Deze rol staat in het eigen AWS-account van deze OneUptime"
OneUptime verzendt niet via de rol, zoals [Aanmelden met een IAM-rol in uw AWS-account](#aanmelden-met-een-iam-rol-in-uw-aws-account) beschrijft. Voeg de voorwaarde `sts:ExternalId` die **De rol in AWS instellen** in de configuratie toont toe aan het vertrouwensbeleid van de rol, of maak de rol in uw eigen AWS-account, en verzend daarna een test-e-mail.
:::

:::details "Mailgun has no domain … in its US region"
Het domein staat niet in de regio waarnaar de configuratie verstuurt. Controleer het **Domein** en zet de **Regio** op `EU` als het domein daar is aangemaakt.
:::

:::details "is not a confirmed sender signature in Postmark" of "is not a verified domain in Resend"
Bevestig de **E-mail van** als afzender, of verifieer het domein ervan, in het dashboard van de provider.
:::

:::details "did not accept the API key" of "did not accept the server API token"
Controleer de sleutel in de configuratie: die van SendGrid heeft toegang tot Mail Send nodig, de verzendsleutel van Mailgun werkt alleen voor zijn eigen domein, Postmark heeft het token van de server nodig, en die van Resend heeft verzendtoegang nodig.
:::

## Volgende stappen

:::cards
- [SMTP](/docs/emails/smtp): In plaats daarvan versturen via uw eigen mailserver of Microsoft 365.
- [Abonnees en aankondigingen](/docs/status-pages/subscribers): De e-mail aan de abonnees van een statuspagina versturen via een SMTP-configuratie van het project.
:::
