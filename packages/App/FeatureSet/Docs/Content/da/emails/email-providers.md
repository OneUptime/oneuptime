# E-mailudbydere

Send OneUptimes e-mail gennem en e-mailudbyders HTTPS-API i stedet for en SMTP-server: Amazon SES, SendGrid, Mailgun, Postmark eller Resend. Et projekt vælger en af dem til en SMTP-konfiguration, og en selvhostet installation kan sende al sin egen e-mail gennem en af dem. API'et nås over HTTPS på port 443, så e-mail stadig kommer ud fra netværk, der blokerer SMTP-portene, og hver udbyders nøgle gemmes krypteret.

:::cards
- [Amazon SES](#amazon-ses): En IAM-adgangsnøgle, en IAM-rolle i din AWS-konto eller serverens egen IAM-rolle og den region, din afsender er verificeret i.
- [SendGrid](#sendgrid): En API-nøgle med adgang til Mail Send.
- [Mailgun](#mailgun): En API-nøgle, afsenderdomænet og dets region.
- [Postmark](#postmark): Serverens API-token.
- [Resend](#resend): En API-nøgle med adgang til at sende.
- [Miljøvariabler](#angiv-serverens-e-mail-med-miljøvariabler): Angiv en selvhostet servers e-mail fra Helm-values eller `config.env`.
- [Fejlfinding](#fejlfinding): Hvad hver udbyders afvisning betyder.
:::

## Vælg en udbyder

:::tabs
@tab Projekt
Åbn **Yderligere indstillinger** under **Projektindstillinger > Notifikationer > Notifikationskanaler**, og klik på **Opret SMTP-konfiguration** i kortet **Brugerdefinerede SMTP-konfigurationer**. I trinnet **Udbyder** angiver du et **Navn** og vælger udbyderen. Det næste trin beder om udbyderens indstillinger, og trinnet **Afsender** om **E-mail fra** og **Fra-navn**. Når konfigurationen er gemt, tjekker **Send test-e-mail** i dens række, at den virker.
@tab Selvhostet instans
Åbn **Indstillinger** i Admin Dashboard og derefter **Notifikationer > E-mails**. Klik i kortet **E-mail-serverindstillinger** på **Rediger server**, og vælg udbyderen som **E-mailservertype**. Udbyderens kort vises nedenunder, for eksempel **Amazon SES-indstillinger**: klik på dets redigeringsknap, for eksempel **Rediger Amazon SES**, og udfyld udbyderens indstillinger og trinnet **Afsender**. Indtil kortet har alt, hvad det skal bruge, siger det, hvad der mangler, og hver e-mail afvises med den indstilling, der skal udfyldes. En server, der udrulles fra kode, kan i stedet angive dem med miljøvariabler: se [Angiv serverens e-mail med miljøvariabler](#angiv-serverens-e-mail-med-miljøvariabler).
:::

| Udbyder | Hvad du skal angive | Hvor OneUptime sender til |
| --- | --- | --- |
| Amazon SES | Adgangsnøgle-id, Hemmelig adgangsnøgle, Region | `https://email.<region>.amazonaws.com` (SES API v2) |
| SendGrid | API-nøgle | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | API-nøgle, Domæne, Region | `https://api.mailgun.net` eller `https://api.eu.mailgun.net` |
| Postmark | Server-API-token | `https://api.postmarkapp.com/email` |
| Resend | API-nøgle | `https://api.resend.com/emails` |

Hver e-mail sendes med sin tekstdel og med sine billeder (OneUptimes logo, skærmbilleder) som indlejrede vedhæftninger. Når en udbyder begrænser, hvor hurtigt du sender, eller fejler i sin egen ende, prøver OneUptime igen efter den ventetid, udbyderen beder om; enhver anden afvisning gemmes i notifikationslogs sammen med det, udbyderen svarede.

## Amazon SES

:::steps
### Verificér afsenderen

I [Amazon SES-konsollen](https://console.aws.amazon.com/ses/) vælger du den region, du vil sende fra, og verificerer under **Identities** din afsenderadresse eller dens domæne. Så længe din konto er i SES-sandboxen, skal du også verificere hver modtager eller anmode om produktionsadgang.

### Opret en adgangsnøgle

Opret en IAM-bruger til OneUptime med en politik, der tillader `ses:SendEmail` på din identitet, og opret derefter en adgangsnøgle til brugeren:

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

En selvhostet installation på AWS kan springe nøglen over og i stedet [logge ind med serverens IAM-rolle](#log-ind-med-serverens-iam-rolle) med den samme politik. Et projekts konfiguration kan også springe den over og [logge ind med en IAM-rolle i din AWS-konto](#log-ind-med-en-iam-rolle-i-din-aws-konto).

### Udfyld trinnet Amazon SES

Behold **Adgangsnøgle** som **Godkendelsestype**, angiv **Adgangsnøgle-id** og **Hemmelig adgangsnøgle**, og sæt **Region** til den region, din identitet er verificeret i, for eksempel `us-east-1`.
:::

### Log ind med serverens IAM-rolle

En selvhostet installation kan sende sine egne e-mails som en IAM-rolle, uden at der gemmes en adgangsnøgle i OneUptime: på AWS den rolle, AWS giver serveren, og alle andre steder en rolle, den logger ind som med IAM Roles Anywhere. Legitimationsoplysningerne udløber inden for timer, og OneUptime henter nye, før de gør. Det gælder kun serverens egne e-mails: Serverens rolle er serverens egen AWS-identitet, ikke et projekts. Et projekts Amazon SES-konfiguration logger ind med en adgangsnøgle eller med [en IAM-rolle i din AWS-konto](#log-ind-med-en-iam-rolle-i-din-aws-konto).

Giv rollen politikken ovenfor, og kør derefter OneUptime som den:

:::tabs
@tab Amazon EKS
Med IAM-roller til servicekonti opretter du rollen med en tillidspolitik for din klynges OIDC-udbyder og lader Helm-chartet oprette en servicekonto med rollens ARN. OneUptimes app- og worker-pods kører som den:

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

Med EKS Pod Identity opretter du i stedet en Pod Identity-tilknytning mellem rollen og den servicekonto og udelader annotationen.
@tab Amazon ECS
Angiv rollen som **Task role** i OneUptimes opgavedefinition.
@tab Amazon EC2
Tilknyt rollen til instansen som dens instansprofil. Kører OneUptime i Docker på instansen, så hæv instansmetadataenes hop-grænse til 2, så containerne kan nå dem:

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
Uden for AWS, på dine egne servere eller i en anden sky, logger serveren ind som en rolle gennem IAM Roles Anywhere, som bytter et X.509-certifikat for rollens legitimationsoplysninger. Opret i IAM Roles Anywhere et trust anchor for din certifikatudsteder og en profil for rollen. Læg derefter AWS' hjælpeprogram til legitimationsoplysninger, `aws_signing_helper`, i en mappe sammen med certifikatet, dets private nøgle og en AWS-konfigurationsfil, hvis profil kører hjælpeprogrammet som sin `credential_process`:

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

Med Docker Compose monterer du mappen skrivebeskyttet og angiver filen og profilen i `docker-compose.override.yml` ved siden af `docker-compose.yml`:

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

Med Helm-chartet monterer du konfigurationen, certifikatet og dets nøgle fra en Secret med `extraVolumes` og `extraVolumeMounts`, sætter `AWS_CONFIG_FILE` og `AWS_PROFILE` med `extraEnv` og lægger hjælpeprogrammet i et image bygget på OneUptimes: en Secret rummer højst 1 MB. OneUptime kører hjælpeprogrammet uden shell, ved dets fulde sti, i højst 30 sekunder og kun fra en konfigurationsfil, det ikke selv kan ændre: en fil, det kan skrive i, afvises.
:::

Klik derefter i Admin Dashboard på **Rediger Amazon SES**, vælg **Denne servers IAM-rolle** som **Godkendelsestype**, og angiv **Region**. Når du gemmer, fjernes en adgangsnøgle, der var gemt før.

OneUptime leder efter serverens legitimationsoplysninger samme steder som AWS' SDK'er, i denne rækkefølge: `AWS_ACCESS_KEY_ID` og `AWS_SECRET_ACCESS_KEY` i dens miljø, den AWS-profil, som `AWS_PROFILE`, `AWS_CONFIG_FILE` eller `AWS_SHARED_CREDENTIALS_FILE` angiver (dens nøgler eller dens `credential_process`), et web identity-token (`AWS_ROLE_ARN` og `AWS_WEB_IDENTITY_TOKEN_FILE`), container-legitimationsendpointet for Amazon ECS og EKS Pod Identity og til sidst EC2's instansmetadatatjeneste (IMDSv2). Er ingen af de tre sat, læser OneUptime ingen AWS-konfigurationsfil.

### Log ind med en IAM-rolle i din AWS-konto

Et projekts Amazon SES-konfiguration kan logge ind med en IAM-rolle i din egen AWS-konto, så der ikke gemmes nogen nøgle i OneUptime. OneUptime logger ind på rollen med sin egen AWS-identitet og et eksternt ID, som kun dit projekts e-mails bruger, og hver session varer en time. Giv rollen politikken ovenfor og en tillidspolitik, der lukker OneUptimes AWS-konto ind med det eksterne ID:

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

Vælg **IAM-rolle i din AWS-konto** som **Godkendelsestype** på konfigurationens trin **Amazon SES**. Under **Rolle-ARN** viser **Opsæt rollen i AWS** dit projekts **Eksternt ID** og denne tillidspolitik med OneUptimes konto og dit ID i, klar til at kopiere. Opret rollen med den, angiv dens **Rolle-ARN** og **Region**, og klik derefter på **Send test-e-mail** i konfigurationens række. Når rollen gemmes, fjernes en tidligere gemt adgangsnøgle.

OneUptime tjekker rollen, før det sender gennem den, og logger aldrig ind på:

- En rolle, hvis tillidspolitik ikke kræver dit projekts eksterne ID: Ethvert projekt, der kender rollens ARN, kunne sende e-mails gennem din konto. Tilføj betingelsen `sts:ExternalId`, og send en test-e-mail, som tjekker rollen igen med det samme. Tjekket kører cirka én gang om dagen og ses i rollens CloudTrail som en `AccessDenied` for `sts:AssumeRole`.
- En rolle i OneUptimes egen AWS-konto, uanset hvad dens tillidspolitik siger. Brug i stedet [serverens IAM-rolle](#log-ind-med-serverens-iam-rolle) til at sende serverens egne e-mails gennem den konto, den kører i.

Det eksterne ID tilhører dit projekt og er ingen hemmelighed. Cloud Connects IAM-roller bruger et andet, så en rolle oprettet til det ene bliver aldrig brugt af det andet. En server uden egen AWS-identitet, hverken en adgangsnøgle til Cloud Connect eller AWS-legitimationsoplysninger, kan ikke logge ind på nogen rolle, og trinnet siger det.

## SendGrid

I SendGrid åbner du **Settings > API Keys** og opretter en nøgle med adgang til **Mail Send**, og du verificerer din afsenderadresse (Single Sender Verification) eller dens domæne (Domain Authentication). Angiv nøglen som **API-nøgle** i trinnet **SendGrid**.

## Mailgun

I Mailgun tilføjer og verificerer du dit afsenderdomæne, for eksempel `mg.example.com`, og opretter derefter en afsendelsesnøgle til det eller bruger din kontos API-nøgle. I trinnet **Mailgun** angiver du **API-nøgle** og **Domæne** og vælger den **Region**, domænet blev oprettet i: `EU` for et domæne i Mailguns EU-region, `US` for de øvrige. **E-mail fra** skal være en adresse på det domæne. Et sandbox-domæne sender kun til sine godkendte modtagere.

## Postmark

I Postmark åbner du den server, der sender, derefter dens fane **API Tokens**, og kopierer serverens API-token: et kontotoken kan ikke sende. Angiv det som **Server-API-token** i trinnet **Postmark**. **E-mail fra** skal være en bekræftet afsendersignatur eller en adresse på et verificeret domæne. Indtil Postmark godkender din konto, sender den kun til adresser på dit eget domæne.

## Resend

I Resend tilføjer og verificerer du dit domæne under **Domains** og opretter derefter en API-nøgle med adgang til at sende under **API Keys**. Angiv den som **API-nøgle** i trinnet **Resend** sammen med en **E-mail fra** på dit verificerede domæne. Resends eget testdomæne sender kun til din egen adresse.

## Angiv serverens e-mail med miljøvariabler

En selvhostet server, der udrulles fra kode, kan starte med at sende e-mails, uden noget at sætte op i hånden: angiv dens e-mailindstillinger med miljøvariabler, fra Terraform eller det, der ellers udruller OneUptime. Når `GLOBAL_EMAIL_SERVER_TYPE` er angivet, sender serveren sine egne e-mails, som variablerne beskriver. Indstillingerne, der er gemt i Admin Dashboard under **Indstillinger** og derefter **Notifikationer > E-mails**, bruges ikke, og den side viser disse skrivebeskyttet, hvert felt med den variabel, der angiver det. Lad `GLOBAL_EMAIL_SERVER_TYPE` være tom for i stedet at sætte e-mail op i Admin Dashboard. Projekternes SMTP-konfigurationer berøres ikke.

| Variabel | Helm-værdi | Hvad den indeholder |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` eller `resend`. Først når den er angivet, læser OneUptime de andre variabler |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | Adressen, som hver e-mail kommer fra |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | Navnet, som hver e-mail kommer fra. Påkrævet for `custom-smtp` og `sendgrid` |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (også når den er tom), eller `microsoft-graph` for at sende gennem Microsoft Graph med OAuth-appen |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | Mailserveren, for eksempel `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | Dens port, for eksempel `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` for kun at sende over en krypteret forbindelse med et gyldigt certifikat, eller `false` (også når den er tom) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (også når den er tom), `oauth` eller `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | Postkassen, der logges ind som, også for `oauth`. Lad den og adgangskoden være tomme for at sende uden at logge ind |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password` eller en Secret, der er navngivet i `email.existingSecret.name` | Dens adgangskode |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (også når den er tom) eller `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | OAuth-appens klient-id |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret` eller en Secret, der er navngivet i `email.existingSecret.name` | Dens klienthemmelighed; for `jwt-bearer` dens private nøgle i PEM-format |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | Dens token-URL |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | Dens scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey` eller en Secret, der er navngivet i `email.existingSecret.name` | SendGrids API-nøgle |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (også når den er tom), eller `server-iam-role` for at logge ind med serverens IAM-rolle |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | Adgangsnøglens id |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey` eller en Secret, der er navngivet i `email.existingSecret.name` | Dens hemmelige adgangsnøgle |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | Regionen, som din afsender er verificeret i, for eksempel `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey` eller en Secret, der er navngivet i `email.existingSecret.name` | Mailguns API-nøgle |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | Afsenderdomænet, for eksempel `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (også når den er tom) eller `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken` eller en Secret, der er navngivet i `email.existingSecret.name` | Postmarks server-API-token |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey` eller en Secret, der er navngivet i `email.existingSecret.name` | Resends API-nøgle |

Kun de variabler, servertypen læser, bruges: `GLOBAL_EMAIL_SMTP_`-variablerne for `custom-smtp` og en udbyders egne for den udbyder. Serverens log og Admin Dashboard nævner enhver anden, der er angivet, som ubrugt.

Med Helm angiver du dem under `email` i dine values. For at holde adgangskoden eller nøglen ude af de values, Helm gemmer med hver release, lægger du den i en Secret, du selv administrerer, og angiver den Secret i `email.existingSecret.name`. Chartet læser den fra den nøgle, der er angivet i `email.existingSecret.key`, ellers fra den nøgle, der er opkaldt efter den: `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` eller `resendApiKey`.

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

Chartet afviser andre `email`-værdier uden `email.serverType`, indstillinger uden den adgangskode eller nøgle, de læser, en adgangskode eller nøgle, der er angivet både i values og i en Secret, og en Secret, som indstillingerne ikke læser noget fra. Med Terraform angiver du de samme værdier på en `helm_release`, med adgangskoden eller nøglen som en følsom værdi.

Med Docker Compose angiver du `GLOBAL_EMAIL_`-indstillingerne i `config.env` og kører derefter `npm run start` for at genskabe containerne.

OneUptime læser variablerne, når den starter. Hvis en af dem er forkert, for eksempel en port, der ikke er et tal, eller en manglende adgangskode, sender serveren ingen e-mails, før det er rettet; serverens log, e-mailindstillingerne i Admin Dashboard og tjeklisten på `/admin/setup` nævner variablen. Adgangskoder og nøgler vises aldrig. For at ændre indstillingerne ændrer du variablerne og genstarter OneUptime: Admin Dashboard ændrer dem ikke.

## Se, hvad serveren har sendt

På en selvhostet server slutter **Indstillinger > Notifikationer > E-mails** i Admin Dashboard med kortet **E-maillog**. Det viser alle e-mails, som serveren har sendt gennem sine egne indstillinger, og som ikke hører til et projekt, f.eks. en nulstilling af adgangskode, et login-link eller en invitation, og alle e-mails, den ikke kunne sende, også et projekts: hvem den gik til, hvornår, hvad den var, og hvad mailtjenesten svarede.

- Slå **Kun mislykkede e-mails** til for kun at se de e-mails, der ikke blev sendt.
- Et projekts e-mail, der blev sendt, står i projektets egne logs, ikke her. En e-mail, der blev sendt gennem et projekts egen mailserver, står her aldrig.
- Loggen gemmer aldrig selve beskeden, for en nulstilling af adgangskode eller et login-link lukker den ind, der har det. Et link i en emnelinje gemmes som `[link]`.
- Kun masteradministratorer kan læse den. Hver e-mail gemmes i 30 dage.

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

## Få besked, når e-mail eller sonderne stopper

Når serverens e-mail holder op med at virke, alle globale sonder holder op med at rapportere, en global sonde kommer bagud (dens monitorer tjekkes, eller dens netværksenheder polles, sjældnere end indstillet), eller App-replikaerne holder op med at give sonderne deres arbejde (de afviser de fleste af deres anmodninger om arbejde i flere minutter), giver OneUptime masteradministratorerne besked, og igen når alt er i orden. En server, hvis sonder alle er brugerdefinerede, får også besked om App-replikaerne. Vælg hvor i kortet **Besked om nedbrud** på samme side:

- **Push til hovedadministratorernes enheder** sender en push-notifikation til alle enheder, hvor en masteradministrator er logget ind i OneUptime-appen. Den er slået til, indtil du slår den fra.
- **Send sms til dette nummer** sender en sms gennem serverens egne sms-indstillinger.
- The **Admin Notification Email** hears about everything but email itself.
- When none of these takes a message, such as on a new server whose push reaches no device yet, each master admin's own email address gets it, unless it is about email.

A message never goes through the channel that stopped, so a message about email never goes by email, and never through a channel the server can't send through right now. A change is told at most once an hour for each, and a thing that stays broken once a day, with for how long. Project members are never told.

En besked om App-replikaerne nævner dem, siger, hvor længe de har afvist sondernes arbejde, og hvor mange sonder. At de deler arbejdet ud igen, meldes først, når ingen har afvist i en halv time, så en replika, der bliver ved med at stoppe og starte, kun meldes én gang. OneUptime-tilstand i Admin-dashboardet viser dem under **Arbejdsfordeling til sonder**, med hvornår det begyndte, i din tidszone og i dit tidsformat.

A [custom notification channel](/docs/self-hosted/custom-notification-channels#when-a-channel-stops-delivering) that is on and stops delivering pages is told of too, the **Admin-notifikations-e-mail** included, and once more when the channels deliver again. The message names the channel and why, such as HTTP 503, never its URL.

OneUptime tells them too, the same way, when a global Runner stops heartbeating. The message names the one that went offline, or says how many did, and whether runbook steps still run on another global Runner. A global Runner counts as offline once it has not heartbeated for 5 minutes, never for the minutes OneUptime itself was down, and as back once it heartbeats again, 6 minutes after it went offline at the soonest, so one that keeps stopping and starting is told of once. See [When a global Runner stops heartbeating](/docs/runbooks/agents#when-a-global-runner-stops-heartbeating).

OneUptime tells them too, the same way, when a global probe stops reporting while another still reports, and once more when they all report again. The message names the probe, says for how long it has not reported, and how many of its monitors no other probe checks. A global probe counts as stopped once it has not reported for 3 minutes, never for the minutes OneUptime itself was down, and each one is named once when it stops, then once a day while it stays stopped. One that no monitor uses and that stopped more than 30 days ago is not told of at all. OneUptime Health in the Admin Dashboard names each one, with when it last reported, in your time zone and on your clock. See [Diagnosing a Disconnected Probe](/docs/probe/custom-probe#undersøg-en-afbrudt-sonde).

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

## Fejlfinding

En test-e-mail, der ikke bliver sendt, siger hvorfor. For enhver anden e-mail åbner du fanen **E-mail** under **Projektindstillinger > Notifikationer > Notifikationslogs** og vælger **Vis statusbesked** i dens række.

:::details "Amazon SES needs a verified identity in …"
**E-mail fra** eller dens domæne er ikke verificeret i den region, der er angivet i konfigurationen, eller kontoen er i SES-sandboxen, og modtageren er ikke verificeret. Verificér den i den region, eller anmod om produktionsadgang.
:::

:::details "Amazon SES does not recognize the access key" eller "did not accept the request's signature"
Kontrollér **Adgangsnøgle-id**, at nøglen er aktiv i IAM, og at **Hemmelig adgangsnøgle** er den, der blev oprettet sammen med den. En signatur afvises også, når serverens ur går forkert.
:::

:::details "The access key may not send with Amazon SES"
IAM-brugerens politik tillader ikke `ses:SendEmail` på din identitet. Tilføj politikken ovenfor.
:::

:::details "This server has no AWS credentials"
Serveren logger ind med sin IAM-rolle, men AWS giver den ingen legitimationsoplysninger. Kør den som rollen, som [Log ind med serverens IAM-rolle](#log-ind-med-serverens-iam-rolle) viser, og genstart derefter OneUptimes pods eller opgaver: en pod får sin rolles indstillinger, når den starter. I Docker på Amazon EC2 siger meddelelsen også, når instansmetadataenes hop-grænse er for lav.
:::

:::details "This server's IAM role may not send with Amazon SES" eller "did not let this server assume the role"
Rollens politik tillader ikke `ses:SendEmail` på din identitet: tilføj politikken ovenfor. Eller, på Amazon EKS, tillader rollens tillidspolitik ikke `sts:AssumeRoleWithWebIdentity` for din klynges OIDC-udbyder og OneUptimes servicekonto.
:::

:::details "This role lets OneUptime sign in without this config's external ID" eller "This role is in this OneUptime's own AWS account"
OneUptime sender ikke gennem rollen, som [Log ind med en IAM-rolle i din AWS-konto](#log-ind-med-en-iam-rolle-i-din-aws-konto) beskriver. Føj betingelsen `sts:ExternalId`, som konfigurationens **Opsæt rollen i AWS** viser, til rollens tillidspolitik, eller opret rollen i din egen AWS-konto, og send derefter en test-e-mail.
:::

:::details "Mailgun has no domain … in its US region"
Domænet er ikke i den region, konfigurationen sender til. Kontrollér **Domæne**, og sæt **Region** til `EU`, hvis domænet blev oprettet der.
:::

:::details "is not a confirmed sender signature in Postmark" eller "is not a verified domain in Resend"
Bekræft **E-mail fra** som afsender, eller verificér dens domæne, i udbyderens dashboard.
:::

:::details "did not accept the API key" eller "did not accept the server API token"
Kontrollér nøglen i konfigurationen: SendGrids skal have adgang til Mail Send, Mailguns afsendelsesnøgle virker kun til sit eget domæne, Postmark skal have serverens token, og Resends skal have adgang til at sende.
:::

## Næste trin

:::cards
- [SMTP](/docs/emails/smtp): Send i stedet gennem din egen mailserver eller Microsoft 365.
- [Abonnenter og meddelelser](/docs/status-pages/subscribers): Send e-mail til en statussides abonnenter via en SMTP-konfiguration i projektet.
:::
