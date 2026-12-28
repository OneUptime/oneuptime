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

## Læs afvisninger og spamklager

At en mailtjeneste tager imod en e-mail, er ikke det samme som, at e-mailen når frem: en postkasse, der blev slettet, efter at dens ejer stoppede, afviser den senere, og en abonnent, der ikke længere vil have e-mails fra statussiden, markerer en som spam. Peg serverens mailtjeneste mod OneUptime, så læser den begge dele:

- E-mailens række i projektets **E-mail-log** skifter fra **Succes** til **Leveret**, **Afvist**, med det, modtagerens mailserver svarede, eller **Markeret som spam**.
- En afvist adresse kommer på **Adresser, som mailserveren afviste** under **Indstillinger > Notifikationer > E-mails** og forsvinder igen, så snart en e-mail til den bliver leveret.
- **OneUptime-tilstand > Levering** tæller hver afvisning som en e-mail, der ikke blev leveret, med dens SMTP-svarkode.
- Når en e-mail, der blev sendt for et vagttilkald, bliver afvist, skrives tilkaldet som ikke leveret: vagtpolitikken kan så tilkalde sit næste niveau med det samme, og en adresse, hvis seneste tilkald blev afvist, tæller ikke længere som en måde at nå personen på. Se [Sådan tilkalder niveauerne folk](/docs/on-call/escalation-rules#sådan-tilkalder-niveauerne-folk).
- Kortet **Afviste e-mails og spamklager** under **Indstillinger > Notifikationer > E-mails** viser de seneste 24 timers andel af afvisninger og klager. OneUptime-tilstand advarer, når andelen af klager kommer over 0,1 %, eller andelen af afvisninger når 5 % (mindst fem afvisninger), de andele, Amazon SES gennemgår en konto ved, og siger, at det skal rettes ved 0,5 % og 10 %, hvor SES kan sætte kontoen på pause, så alle e-mails fejler.

Kun serverens egen mailtjeneste læses. En e-mail, der er sendt gennem et projekts egen mailserver, gennem Microsoft Graph eller før dette blev sat op, beholder **Succes**. En e-mail, som mailtjenesten ikke sendte eller holdt op med at forsøge at levere (en fuld postkasse, en adresse på dens spærreliste), skifter til **Fejl** med tjenestens begrundelse. Den tæller som ikke leveret og ikke som en afvisning, og også dens vagttilkald skrives som ikke leveret. Så længe mailtjenesten stadig prøver, ændres intet.

For at sætte det op skal du kopiere mailtjenestens adresse fra **Begivenheds-URL'er** på kortet, f.eks. `https://oneuptime.example.com/api/notification/email/events/sendgrid`, og derefter:

| Mailtjeneste | I mailtjenesten | Gem under **Rediger e-mail-begivenheder** |
| --- | --- | --- |
| Amazon SES | Opret et SNS-emne, og send identitetens eller konfigurationssættets notifikationer om afvisninger, klager og leveringer til det. Vælg også **Rejects** i et konfigurationssæt. Gem først dets ARN her, og abonner derefter adressen på emnet over HTTPS: OneUptime bekræfter abonnementet. | Emnets ARN under **ARN'er for Amazon SNS-emner**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: adressen som Post URL, med Delivered, Bounced, Dropped og Spam Reports, og **Signed Event Webhook Requests** slået til. | Den **Verification Key**, SendGrid viser. |
| Mailgun | **Sending > Webhooks**: adressen til Delivered Messages, Permanent Failure og Spam Complaints. | **HTTP webhook signing key**. |
| Postmark | Serverens **Webhooks**: adressen med et brugernavn og en adgangskode, du selv vælger, i den, f.eks. `https://name:password@oneuptime.example.com/...`, til Delivery, Bounce og Spam Complaint. | Det samme brugernavn og den samme adgangskode. |
| Resend | **Webhooks**: adressen til `email.delivered`, `email.bounced`, `email.suppressed`, `email.failed` og `email.complained`. | Webhookens **Signing Secret**, der starter med `whsec_`. |

En hændelse, der ikke er signeret med det, du har gemt, afvises, og det samme gør alle hændelser fra en mailtjeneste, som der intet er gemt for: serverens log siger hvorfor, én gang i minuttet. Mailguns signeringsnøgle, Resends signeringshemmelighed og Postmark-adgangskoden gemmes krypteret. SendGrids verifikationsnøgle er en offentlig nøgle, og et emnes ARN er ikke en hemmelighed.

## Få besked, når e-mail eller sonderne stopper

Når serverens e-mail holder op med at virke, alle globale sonder holder op med at rapportere, en global sonde kommer bagud (dens monitorer tjekkes, eller dens netværksenheder polles, sjældnere end indstillet), eller App-replikaerne holder op med at give sonderne deres arbejde (de afviser de fleste af deres anmodninger om arbejde i flere minutter), giver OneUptime masteradministratorerne besked, og igen når alt er i orden. En server, hvis sonder alle er brugerdefinerede, får også besked om App-replikaerne. Vælg hvor i kortet **Besked om nedbrud** under **OneUptime-tilstand** i Admin-dashboardet:

- **Push til hovedadministratorernes enheder** sender en push-notifikation til alle enheder, hvor en masteradministrator er logget ind i OneUptime-appen. Den er slået til, indtil du slår den fra.
- **Send sms til dette nummer** sender en sms gennem serverens egne sms-indstillinger.
- **Admin-notifikations-e-mail** hører om alt undtagen e-mail selv.
- Når ingen af disse tager imod en besked, f.eks. på en ny server, hvis push endnu ikke når nogen enhed, får hver masteradministrators egen e-mailadresse den, medmindre den handler om e-mail.

En besked går aldrig gennem den kanal, der er stoppet, så en besked om e-mail sendes aldrig som e-mail og aldrig gennem en kanal, serveren ikke kan sende gennem lige nu. At noget virker igen, meldes ved OneUptimes næste kontrol, inden for 5 minutter. Enhver anden ændring venter, til der er gået en time siden den seneste besked om det samme, og noget, der bliver ved med at være i stykker, meldes én gang om dagen med, hvor længe det har varet. Projektmedlemmer får kun besked, når deres projekt er tilføjet under **Advarselsdestinationer** nedenfor.

En besked om App-replikaerne nævner dem, siger, hvor længe de har afvist sondernes arbejde, og hvor mange sonder. At de deler arbejdet ud igen, meldes først, når ingen har afvist i en halv time, så en replika, der bliver ved med at stoppe og starte, kun meldes én gang. OneUptime-tilstand i Admin-dashboardet viser dem under **Arbejdsfordeling til sonder**, med hvornår det begyndte, i din tidszone og i dit tidsformat.

En [brugerdefineret notifikationskanal](/docs/self-hosted/custom-notification-channels#når-en-kanal-holder-op-med-at-levere), der er slået til og holder op med at levere tilkald, meldes også, **Admin-notifikations-e-mail** medregnet, og én gang til, når kanalerne leverer igen. Beskeden nævner kanalen og hvorfor, f.eks. HTTP 503, aldrig dens URL.

OneUptime giver dem også besked på samme måde, når en global Runner holder op med at sende heartbeats. Beskeden nævner den, der gik offline, eller siger, hvor mange der gjorde, og om runbook-trin stadig kører på en anden global Runner. En global Runner tæller som offline, når den ikke har sendt et heartbeat i 5 minutter, aldrig for de minutter, OneUptime selv var nede, og som tilbage, så snart den sender heartbeats igen, tidligst 6 minutter efter at den gik offline, så en, der bliver ved med at stoppe og starte, kun meldes én gang. Se [Når en global Runner holder op med at sende heartbeats](/docs/runbooks/agents#når-en-global-runner-holder-op-med-at-sende-heartbeats).

OneUptime giver dem også besked på samme måde, når en global sonde holder op med at rapportere, mens en anden stadig rapporterer, og én gang til, når de alle rapporterer igen. Beskeden nævner sonden, siger, hvor længe den ikke har rapporteret, og hvor mange af dens monitorer ingen anden sonde tjekker. En global sonde tæller som stoppet, når den ikke har rapporteret i 3 minutter, aldrig for de minutter, OneUptime selv var nede, og hver enkelt nævnes én gang, når den stopper, og derefter én gang om dagen, så længe den forbliver stoppet. En, som ingen monitor bruger, og som stoppede for mere end 30 dage siden, meldes slet ikke. OneUptime-tilstand i Admin-dashboardet nævner hver enkelt med, hvornår den sidst rapporterede, i din tidszone og efter dit ur. Se [Undersøg en afbrudt sonde](/docs/probe/custom-probe#undersøg-en-afbrudt-sonde).

Serverens egne SMS, telefonopkald, push-notifikationer, WhatsApp og Telegram meldes også, når de holder op med at blive sendt, aldrig gennem den, der er stoppet. En besked om SMS eller opkald giver Twilios fejlkode, og hvad den betyder.

Serverens egne Slack- og Microsoft Teams-apps meldes også, når en af dem holder op med at virke for alle projekter, for eksempel når Slack afviser Slack-appens klient-ID eller -hemmelighed, eller Microsoft Teams-appens klienthemmelighed er udløbet. Kun en app, der har virket før, meldes: en, der ikke er sat op, kun er delvist sat op eller aldrig har virket, forbliver et fund i OneUptime-tilstand. Beskeden siger, hvad der stoppede appen, aldrig en hemmelighed, og en anden siger, når den virker igen. Se [Når OneUptime-tilstand siger, at Slack-appen ikke virker](/docs/self-hosted/slack-integration#når-oneuptime-tilstand-siger-at-slack-appen-ikke-virker) og [Når OneUptime-tilstand siger, at Microsoft Teams-appen ikke virker](/docs/self-hosted/microsoft-teams-integration#når-oneuptime-tilstand-siger-at-microsoft-teams-appen-ikke-virker).

En sikkerhedskopiering, der mislykkes, eller ingen sikkerhedskopi i en uge, meldes også, som **Serveropsætning** i Admin-dashboardet siger det, og det gør alt andet, OneUptime-tilstand finder, der skal rettes: når to tjek har set det, én gang om dagen, så længe det varer, og når det er rettet, med hvor længe det varede. Når Enterprise Editions planlagte sikkerhedskopier stopper, siger beskeden hvorfor, og når en masteradministrator har slået dem fra, sendes den én gang, ikke hver dag. Det, en kapacitets-e-mail allerede har fortalt hver masteradministrator, sendes ikke til dem igen.

Under sine valg viser kortet alt, hvad det melder, hvornår det sidst gjorde det, og hvor dets næste besked sendes hen. Det siger, hvor mange enheder push når, og advarer, når ingen ville få besked om, at e-mail er stoppet. **Send test** sender en test ad alle valgte veje og siger, hvad hver gjorde.

Når selve OneUptime stopper, eller dens PostgreSQL gør, sendes der ingen besked om nedbrud. For at høre om det skal du [lade den sende et heartbeat](/docs/self-hosted/monitor-oneuptime#før-du-starter) til en anden OneUptime eller til OneUptime Cloud.

### En ugentlig oversigt

Mandag morgen mellem 08:00 og 09:00 servertid får hver masteradministrator og **Admin-notifikations-e-mail** én e-mail, der opsummerer ugen i OneUptime-tilstand:

- hver dags score: andelen af dagens tjek, der ikke fandt noget at rette;
- det, der stadig er åbent, og det, der åbnede og blev løst i ugens løb, med det, der skal rettes, først og derefter det, der har varet længst: fem af dem, hver med et link til den side, det rettes på, og et link til OneUptime-tilstand for resten;
- det, der slipper op inden for 30 dage i sit nuværende tempo, f.eks. en ClickHouse-disk eller Valkeys hukommelse;
- en nyere udgivelse af OneUptime, når der er kommet en.

Den sendes kun, når der er noget at sige: en uge, hvor intet er åbent, intet åbnede eller blev løst, og intet er ved at slippe op, sender intet. Du stopper den ved at slå **Ugentlig tilstandsoversigt** fra i kortet **Besked om nedbrud**. Indtil en masteradministrator vælger, er den slået til på en selvhostet server og slået fra på OneUptime Cloud.

### Send dem også et andet sted hen

Under **Advarselsdestinationer**, under kortet **Besked om nedbrud**, kan du tilføje op til 10 steder, som hver besked om nedbrud også går til, så de, der passer OneUptime, hører om det dér, hvor de allerede arbejder:

- **Webhook**: hver begivenhed sendes som JSON til URL'en, signeret med en delt hemmelighed. Se [En webhooks begivenheder](#en-webhooks-begivenheder).
- **Slack** og **Microsoft Teams**: en kanals indgående webhook eller URL'en til en Teams-workflow, der skriver i en kanal. Beskeden siger det samme som e-mailen, med links til OneUptime-tilstand og til vejledningen.
- **PagerDuty**: integrationsnøglen til Events API v2 for en tjeneste, i regionen US eller EU. Hvert problem åbner én hændelse, der løses, når problemet er ovre.
- **Opsgenie**: nøglen til et teams API-integration, i regionen US eller EU. Hvert problem åbner én advarsel, der lukkes, når problemet er ovre.
- **En anden OneUptime eller OneUptime Cloud**: dens URL og en API-nøgle til det projekt, advarslerne skal åbnes i.
- **Et projekt på denne server**.

En destination får besked om, hvad der skal rettes, og når det er ovre. En advarsel om, at en grænse er nær, som en disk, der er 80 % fuld, går kun til masteradministratorerne, via e-mail.

Vælg hellere en anden OneUptime eller OneUptime Cloud end et projekt på denne server. Når denne server er nede, er et projekt på den også nede, og det tilkalder sin vagt via denne servers egen e-mail, SMS, opkald og push. Derfor får et projekt på denne server aldrig en besked om det, der ville forhindre det i at tilkalde: denne servers e-mail, SMS, opkald, push, WhatsApp, Telegram, Microsoft Teams-app, brugerdefinerede notifikationskanaler, baggrundsarbejde, Valkey- eller PostgreSQL-forbindelser.

Et OneUptime-projekt får en advarsel for hvert problem, med projektets højeste alvorlighedsgrad for advarsler, der ikke er arkiveret, og etiketten `oneuptime-server`, så projektets vagtregler for advarsler kan tilkalde den, de nævner for den etiket. Angiv en vagtpolitiks id for også at tilkalde den politik. Advarslen løses, når problemet er ovre. Løser nogen den før det, åbner den næste påmindelse, senest en dag senere, en ny. API-nøglen til et projekt i et andet OneUptime skal have tilladelserne **Projektmedlem** og **Create Label**, den sidste for at oprette etiketten.

En destination, der ikke tager imod en besked, forhindrer ingen anden i at få den. Når én destination har taget imod den, får masteradministratorernes egen e-mail den ikke. En besked om, at problemet er løst, sendes igen 5 minutter senere til en destination, der ikke tog imod den. **Send test** i en destinations række sender den en test, der løses med det samme dér, hvor den åbner en hændelse eller en advarsel, og siger, om den kom frem, og hvis ikke, hvad modtageren svarede. Den siger også, når en advarsel måtte åbnes uden sin etiket eller uden sin vagtpolitik, fordi den er arkiveret eller væk. Sådan en advarsel tilkalder måske ingen, så masteradministratorernes egen e-mail får også beskeden.

Når du sletter noget, der er i stykker, eller slår det fra, for eksempel en global sonde, er problemet også ovre: hver destination løser det, den har åbent om det, og siger hvorfor. Ingen får at vide, at det virker igen.

#### En webhooks begivenheder

Hver begivenhed er en `POST` med JSON:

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

- `event` er `opened`, `reminder` (én gang om dagen, mens problemet varer), `cleared` eller `test`.
- `findingKey` navngiver problemet: et fund i OneUptime-tilstand eller `outage:` og det, der stoppede, f.eks. `outage:email`.
- `level` er `fix` eller `warn`. `fix` siger, hvad du skal gøre, og er tom, når `words` siger det.
- `adminUrl` åbner den side, hvor problemet rettes, eller OneUptime-tilstand. `guideUrl` åbner dets vejledning eller er `null`.
- Headeren `X-OneUptime-Event` nævner også begivenheden, f.eks. `server-alert.opened`.
- Headeren `X-OneUptime-Signature` er `sha256=` og HMAC-SHA256 af indholdet, i hex, med den delte hemmelighed som nøgle. Tjek den mod indholdet, som det kom frem, før du handler på begivenheden:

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

Svar med en 2xx, når du har fået begivenheden. En modtager, der svarer 429 eller en 5xx, får den sendt igen, højst to gange, efter 1 sekund og derefter 2, eller efter sin `Retry-After`, når den angiver en, op til 5 sekunder.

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
