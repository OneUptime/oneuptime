# E-postleverandører

Send e-posten fra OneUptime gjennom HTTPS-API-et til en e-postleverandør i stedet for en SMTP-server: Amazon SES, SendGrid, Mailgun, Postmark eller Resend. Et prosjekt velger én av dem for en SMTP-konfigurasjon, og en selvdriftet installasjon kan sende all sin egen e-post gjennom én av dem. API-et nås over HTTPS på port 443, så e-post kommer fortsatt ut fra nettverk som blokkerer SMTP-portene, og nøkkelen til hver leverandør lagres kryptert.

:::cards
- [Amazon SES](#amazon-ses): En IAM-tilgangsnøkkel, en IAM-rolle i AWS-kontoen din eller serverens egen IAM-rolle, og regionen avsenderen din er verifisert i.
- [SendGrid](#sendgrid): En API-nøkkel med tilgang til Mail Send.
- [Mailgun](#mailgun): En API-nøkkel, avsenderdomenet og regionen til domenet.
- [Postmark](#postmark): Serverens API-token.
- [Resend](#resend): En API-nøkkel med tilgang til å sende.
- [Miljøvariabler](#angi-serverens-e-post-med-miljøvariabler): Angi e-posten til en selvdriftet server fra Helm-values eller `config.env`.
- [Feilsøking](#feilsøking): Hva avvisningen fra hver leverandør betyr.
:::

## Velg en leverandør

:::tabs
@tab Prosjekt
Åpne **Flere innstillinger** under **Prosjektinnstillinger > Varslinger > Varslingskanaler**, og klikk på **Opprett SMTP-konfigurasjon** i kortet **Egendefinerte SMTP-konfigurasjoner**. I trinnet **Leverandør** fyller du inn et **Navn** og velger leverandøren. Neste trinn ber om innstillingene for den leverandøren, og trinnet **Avsender** om **E-post fra** og **Fra-navn**. Når konfigurasjonen er lagret, sjekker **Send test-e-post** i raden at den virker.
@tab Selvdriftet instans
Åpne **Innstillinger** i Admin Dashboard, og deretter **Varslinger > E-poster**. Klikk i kortet **E-post-serverinnstillinger** på **Rediger server**, og velg leverandøren som **E-posttjenertype**. Leverandørens kort vises under, for eksempel **Amazon SES-innstillinger**: klikk på redigeringsknappen, for eksempel **Rediger Amazon SES**, og fyll ut leverandørens innstillinger og trinnet **Avsender**. Inntil kortet har alt det trenger, sier det hva som mangler, og hver e-post avvises med innstillingen som må fylles ut. En server som rulles ut fra kode, kan i stedet angi dem med miljøvariabler: se [Angi serverens e-post med miljøvariabler](#angi-serverens-e-post-med-miljøvariabler).
:::

| Leverandør | Hva du skriver inn | Hvor OneUptime sender til |
| --- | --- | --- |
| Amazon SES | Tilgangsnøkkel-ID, Hemmelig tilgangsnøkkel, Region | `https://email.<region>.amazonaws.com` (SES API v2) |
| SendGrid | API-nøkkel | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | API-nøkkel, Domene, Region | `https://api.mailgun.net` eller `https://api.eu.mailgun.net` |
| Postmark | Server-API-token | `https://api.postmarkapp.com/email` |
| Resend | API-nøkkel | `https://api.resend.com/emails` |

Hver e-post sendes med en tekstdel, og med bildene sine (OneUptimes logo, skjermbilder) som innebygde vedlegg. Når en leverandør begrenser hvor raskt du sender, eller feiler på sin side, prøver OneUptime igjen etter ventetiden leverandøren ber om; alle andre avvisninger lagres i varslingsloggene, sammen med det leverandøren svarte.

## Amazon SES

:::steps
### Verifiser avsenderen

I [Amazon SES-konsollen](https://console.aws.amazon.com/ses/) velger du regionen du skal sende fra, og verifiserer avsenderadressen din eller domenet til den under **Identities**. Så lenge kontoen din er i SES-sandboxen, må du også verifisere hver mottaker, eller be om produksjonstilgang.

### Opprett en tilgangsnøkkel

Opprett en IAM-bruker for OneUptime med en policy som tillater `ses:SendEmail` på identiteten din, og opprett deretter en tilgangsnøkkel for brukeren:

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

En selvdriftet installasjon på AWS kan hoppe over nøkkelen og i stedet [logge inn med serverens IAM-rolle](#logg-inn-med-serverens-iam-rolle), med den samme policyen. Et prosjekts konfigurasjon kan også hoppe over den og [logge inn med en IAM-rolle i AWS-kontoen din](#logg-inn-med-en-iam-rolle-i-aws-kontoen-din).

### Fyll ut trinnet Amazon SES

Behold **Tilgangsnøkkel** som **Autentiseringstype**, fyll inn **Tilgangsnøkkel-ID** og **Hemmelig tilgangsnøkkel**, og sett **Region** til regionen identiteten din er verifisert i, for eksempel `us-east-1`.
:::

### Logg inn med serverens IAM-rolle

En selvdriftet installasjon kan sende sin egen e-post som en IAM-rolle, uten at noen tilgangsnøkkel lagres i OneUptime: på AWS rollen AWS gir serveren, alle andre steder en rolle den logger inn som med IAM Roles Anywhere. Legitimasjonen utløper i løpet av timer, og OneUptime henter ny før den gjør det. Dette gjelder bare serverens egen e-post: Serverens rolle er serverens egen AWS-identitet, ikke et prosjekts. Et prosjekts Amazon SES-konfigurasjon logger inn med en tilgangsnøkkel, eller med [en IAM-rolle i AWS-kontoen din](#logg-inn-med-en-iam-rolle-i-aws-kontoen-din).

Gi rollen policyen ovenfor, og kjør deretter OneUptime som den:

:::tabs
@tab Amazon EKS
Med IAM-roller for tjenestekontoer oppretter du rollen med en tillitspolicy for klyngens OIDC-leverandør, og lar Helm-chartet opprette en tjenestekonto med rollens ARN. OneUptimes app- og worker-poder kjører som den:

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

Med EKS Pod Identity oppretter du i stedet en Pod Identity-tilknytning mellom rollen og den tjenestekontoen, og utelater annotasjonen.
@tab Amazon ECS
Angi rollen som **Task role** i OneUptimes oppgavedefinisjon.
@tab Amazon EC2
Knytt rollen til instansen som instansprofilen dens. Med OneUptime i Docker på instansen øker du hop-grensen for instansmetadataene til 2, slik at containerne kan nå dem:

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
Utenfor AWS, på dine egne servere eller i en annen sky, logger serveren inn som en rolle gjennom IAM Roles Anywhere, som bytter et X.509-sertifikat mot rollens legitimasjon. Opprett et trust anchor for sertifikatutstederen din og en profil for rollen i IAM Roles Anywhere. Legg deretter AWS sitt hjelpeprogram for legitimasjon, `aws_signing_helper`, i en mappe sammen med sertifikatet, den private nøkkelen og en AWS-konfigurasjonsfil der profilen kjører hjelpeprogrammet som sin `credential_process`:

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

Med Docker Compose monterer du mappen skrivebeskyttet og angir filen og profilen i `docker-compose.override.yml`, ved siden av `docker-compose.yml`:

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

Med Helm-chartet monterer du konfigurasjonen, sertifikatet og nøkkelen fra en Secret med `extraVolumes` og `extraVolumeMounts`, setter `AWS_CONFIG_FILE` og `AWS_PROFILE` med `extraEnv` og legger hjelpeprogrammet i et image bygget på OneUptimes: en Secret rommer høyst 1 MB. OneUptime kjører hjelpeprogrammet uten shell, med full sti, i høyst 30 sekunder og bare fra en konfigurasjonsfil den ikke selv kan endre: en fil den kan skrive til, avvises.
:::

Klikk deretter **Rediger Amazon SES** i Admin Dashboard, velg **Denne serverens IAM-rolle** som **Autentiseringstype**, og fyll inn **Region**. Når du lagrer, fjernes en tilgangsnøkkel som var lagret fra før.

OneUptime ser etter serverens legitimasjon der AWS-SDK-ene gjør det, i denne rekkefølgen: `AWS_ACCESS_KEY_ID` og `AWS_SECRET_ACCESS_KEY` i miljøet, AWS-profilen som `AWS_PROFILE`, `AWS_CONFIG_FILE` eller `AWS_SHARED_CREDENTIALS_FILE` angir (nøklene eller `credential_process`), et webidentitetstoken (`AWS_ROLE_ARN` og `AWS_WEB_IDENTITY_TOKEN_FILE`), endepunktet for containerlegitimasjon i Amazon ECS og EKS Pod Identity, og til slutt instansmetadatatjenesten i EC2 (IMDSv2). Er ingen av de tre satt, leser ikke OneUptime noen AWS-konfigurasjonsfil.

### Logg inn med en IAM-rolle i AWS-kontoen din

Et prosjekts Amazon SES-konfigurasjon kan logge inn med en IAM-rolle i din egen AWS-konto, slik at ingen nøkkel lagres i OneUptime. OneUptime logger inn på rollen med sin egen AWS-identitet og en ekstern ID som bare prosjektets e-post bruker, og hver økt varer en time. Gi rollen policyen ovenfor, og en tillitspolicy som slipper inn OneUptimes AWS-konto med den eksterne ID-en:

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

Velg **IAM-rolle i AWS-kontoen din** som **Autentiseringstype** i konfigurasjonens trinn **Amazon SES**. Under **Rolle-ARN** viser **Sett opp rollen i AWS** prosjektets **Ekstern ID** og denne tillitspolicyen med OneUptimes konto og ID-en din i, klar til å kopieres. Opprett rollen med den, fyll inn **Rolle-ARN** og **Region**, og klikk deretter **Send test-e-post** i konfigurasjonens rad. Når rollen lagres, fjernes en tilgangsnøkkel som er lagret fra før.

OneUptime sjekker rollen før det sender gjennom den, og logger aldri inn på:

- En rolle der tillitspolicyen ikke krever prosjektets eksterne ID: Ethvert prosjekt som kjenner rollens ARN, kunne sende e-post gjennom kontoen din. Legg til betingelsen `sts:ExternalId`, og send en test-e-post, som sjekker rollen på nytt med en gang. Sjekken kjører omtrent én gang om dagen, og vises i rollens CloudTrail som en `AccessDenied` for `sts:AssumeRole`.
- En rolle i OneUptimes egen AWS-konto, uansett hva tillitspolicyen sier. For å sende serverens egen e-post gjennom kontoen den kjører i, bruk i stedet [serverens IAM-rolle](#logg-inn-med-serverens-iam-rolle).

Den eksterne ID-en tilhører prosjektet ditt og er ingen hemmelighet. Cloud Connects IAM-roller bruker en annen, så en rolle laget for det ene blir aldri brukt av det andre. En server uten egen AWS-identitet, verken en tilgangsnøkkel for Cloud Connect eller AWS-legitimasjon, kan ikke logge inn på noen rolle, og trinnet sier det.

## SendGrid

I SendGrid åpner du **Settings > API Keys** og oppretter en nøkkel med tilgang til **Mail Send**, og du verifiserer avsenderadressen din (Single Sender Verification) eller domenet til den (Domain Authentication). Skriv inn nøkkelen som **API-nøkkel** i trinnet **SendGrid**.

## Mailgun

I Mailgun legger du til og verifiserer avsenderdomenet ditt, for eksempel `mg.example.com`, og oppretter deretter en sendenøkkel for det, eller bruker API-nøkkelen til kontoen din. I trinnet **Mailgun** fyller du inn **API-nøkkel** og **Domene**, og setter **Region** til regionen domenet ble opprettet i: `EU` for et domene i Mailguns EU-region, `US` for de andre. **E-post fra** må være en adresse på det domenet. Et sandbox-domene sender bare til mottakerne det har godkjent.

## Postmark

I Postmark åpner du serveren som sender, deretter fanen **API Tokens**, og kopierer serverens API-token: et kontotoken kan ikke sende. Skriv det inn som **Server-API-token** i trinnet **Postmark**. **E-post fra** må være en bekreftet avsendersignatur, eller en adresse på et verifisert domene. Inntil Postmark godkjenner kontoen din, sender den bare til adresser på ditt eget domene.

## Resend

I Resend legger du til og verifiserer domenet ditt under **Domains**, og oppretter deretter en API-nøkkel med tilgang til å sende under **API Keys**. Skriv den inn som **API-nøkkel** i trinnet **Resend**, med en **E-post fra** på det verifiserte domenet ditt. Resends eget testdomene sender bare til din egen adresse.

## Angi serverens e-post med miljøvariabler

En selvdriftet server som rulles ut fra kode, kan starte med å sende e-post, uten noe å sette opp for hånd: angi e-postinnstillingene med miljøvariabler, fra Terraform eller det som ellers ruller ut OneUptime. Så snart `GLOBAL_EMAIL_SERVER_TYPE` er angitt, sender serveren sin egen e-post slik variablene beskriver. Innstillingene som er lagret i Admin Dashboard under **Innstillinger** og deretter **Varslinger > E-poster**, brukes ikke, og den siden viser disse skrivebeskyttet, hvert felt med variabelen som angir det. La `GLOBAL_EMAIL_SERVER_TYPE` stå tom for i stedet å sette opp e-post i Admin Dashboard. Prosjektenes SMTP-konfigurasjoner berøres ikke.

| Variabel | Helm-verdi | Hva den inneholder |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` eller `resend`. Først når den er angitt, leser OneUptime de andre variablene |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | Adressen hver e-post kommer fra |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | Navnet hver e-post kommer fra. Påkrevd for `custom-smtp` og `sendgrid` |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (også når den er tom), eller `microsoft-graph` for å sende gjennom Microsoft Graph med OAuth-appen |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | E-posttjeneren, for eksempel `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | Porten dens, for eksempel `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` for bare å sende over en kryptert tilkobling med et gyldig sertifikat, eller `false` (også når den er tom) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (også når den er tom), `oauth` eller `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | Postboksen det logges inn som, også for `oauth`. La den og passordet stå tomme for å sende uten å logge inn |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`, eller en Secret som er navngitt i `email.existingSecret.name` | Passordet dens |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (også når den er tom) eller `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | Klient-ID-en til OAuth-appen |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`, eller en Secret som er navngitt i `email.existingSecret.name` | Klienthemmeligheten dens; for `jwt-bearer` den private nøkkelen i PEM-format |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | Token-URL-en dens |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | Scopet dens |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`, eller en Secret som er navngitt i `email.existingSecret.name` | API-nøkkelen til SendGrid |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (også når den er tom), eller `server-iam-role` for å logge inn med serverens IAM-rolle |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | ID-en til tilgangsnøkkelen |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`, eller en Secret som er navngitt i `email.existingSecret.name` | Den hemmelige tilgangsnøkkelen dens |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | Regionen avsenderen din er verifisert i, for eksempel `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`, eller en Secret som er navngitt i `email.existingSecret.name` | API-nøkkelen til Mailgun |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | Avsenderdomenet, for eksempel `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (også når den er tom) eller `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`, eller en Secret som er navngitt i `email.existingSecret.name` | Server-API-tokenet til Postmark |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`, eller en Secret som er navngitt i `email.existingSecret.name` | API-nøkkelen til Resend |

Bare variablene servertypen leser, brukes: `GLOBAL_EMAIL_SMTP_`-variablene for `custom-smtp`, og en leverandørs egne for den leverandøren. Serverens logg og Admin Dashboard nevner enhver annen som er angitt, som ubrukt.

Med Helm angir du dem under `email` i dine values. For å holde passordet eller nøkkelen utenfor de values Helm lagrer med hver release, legger du det i en Secret du selv administrerer, og angir den Secret-en i `email.existingSecret.name`. Chartet leser det fra nøkkelen som er angitt i `email.existingSecret.key`, ellers fra nøkkelen som er oppkalt etter det: `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` eller `resendApiKey`.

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

Chartet avviser andre `email`-verdier uten `email.serverType`, innstillinger uten passordet eller nøkkelen de leser, et passord eller en nøkkel som er angitt både i values og i en Secret, og en Secret som innstillingene ikke leser noe fra. Med Terraform angir du de samme verdiene på en `helm_release`, med passordet eller nøkkelen som en sensitiv verdi.

Med Docker Compose angir du `GLOBAL_EMAIL_`-innstillingene i `config.env` og kjører deretter `npm run start` for å gjenopprette containerne.

OneUptime leser variablene når den starter. Hvis én av dem er feil, for eksempel en port som ikke er et tall, eller et manglende passord, sender serveren ingen e-post før det er rettet; serverens logg, e-postinnstillingene i Admin Dashboard og sjekklisten på `/admin/setup` nevner variabelen. Passord og nøkler vises aldri. For å endre innstillingene endrer du variablene og starter OneUptime på nytt: Admin Dashboard endrer dem ikke.

## Se hva serveren har sendt

På en selvhostet server slutter **Innstillinger > Varslinger > E-poster** i Admin Dashboard med kortet **E-postlogg**. Det viser hver e-post serveren har sendt gjennom sine egne innstillinger som ikke hører til noe prosjekt, for eksempel en tilbakestilling av passord, en innloggingslenke eller en invitasjon, og hver e-post den ikke klarte å sende, også et prosjekts: hvem den gikk til, når, hva den var, og hva e-posttjenesten svarte.

- Slå på **Bare e-poster som mislyktes** for å se bare e-postene som ikke ble sendt.
- Et prosjekts e-post som ble sendt, står i prosjektets egne logger, ikke her. En e-post sendt gjennom et prosjekts egen e-postserver står aldri her.
- Loggen lagrer aldri selve meldingen, for en tilbakestilling av passord eller en innloggingslenke slipper inn den som har den. En lenke i et emne lagres som `[link]`.
- Bare hovedadministratorer kan lese den. Hver e-post lagres i 30 dager.

## Les returnerte e-poster og spamklager

At en e-posttjeneste tar imot en e-post, betyr ikke at e-posten kommer frem: En postboks som ble slettet etter at eieren sluttet, returnerer den senere, og en abonnent som ikke lenger vil ha e-post fra statussiden, merker en som spam. Pek serverens e-posttjeneste mot OneUptime, så leser den begge deler:

- Raden for e-posten i prosjektets **E-postlogg** går fra **Suksess** til **Levert**, **Returnert**, med det mottakerens e-postserver svarte, eller **Merket som spam**.
- En returnert adresse kommer med i **Adresser e-postserveren avviste** på **Innstillinger > Varslinger > E-poster**, og forsvinner derfra når en e-post til den blir levert.
- **OneUptime-tilstand > Levering** teller hver returnerte e-post som en e-post som ikke ble levert, med SMTP-svarkoden.
- Når e-posten for en vakttilkalling blir returnert, skrives tilkallingen som ikke levert: vaktpolicyen kan da varsle neste nivå med en gang, og en adresse der de siste tilkallingene ble returnert, regnes ikke lenger som en vei til personen. Se [Slik varsler nivåene folk](/docs/on-call/escalation-rules#slik-varsler-nivåene-folk).
- Kortet **Returnerte e-poster og spamklager** på **Innstillinger > Varslinger > E-poster** viser andelen returnerte e-poster og spamklager de siste 24 timene. OneUptime-tilstand advarer når klageandelen passerer 0,1 % eller returandelen når 5 % (minst fem returnerte), andelene Amazon SES vurderer en konto ved, og sier at det må rettes ved 0,5 % og 10 %, der SES kan sette kontoen på pause og hver e-post feiler.

Bare serverens egen e-posttjeneste leses. En e-post som ble sendt gjennom et prosjekts egen e-postserver, gjennom Microsoft Graph, eller før dette ble satt opp, beholder **Suksess**. En e-post som e-posttjenesten ikke sendte, eller sluttet å prøve å levere (en full postboks, en adresse på tjenestens sperreliste), går til **Feil**, med tjenestens begrunnelse. Den telles som ikke levert og ikke som returnert, og vakttilkallingen den ble sendt for, skrives også som ikke levert. Så lenge e-posttjenesten fortsatt prøver, endres ingenting.

For å sette det opp kopierer du adressen til e-posttjenesten fra **URL-er for hendelser** på kortet, for eksempel `https://oneuptime.example.com/api/notification/email/events/sendgrid`, og deretter:

| E-posttjeneste | I e-posttjenesten | Lagre under **Rediger e-posthendelser** |
| --- | --- | --- |
| Amazon SES | Opprett et SNS-emne, og send identitetens eller konfigurasjonssettets varsler om returer, klager og leveringer til det. Velg også **Rejects** i et konfigurasjonssett. Lagre ARN-en til emnet her først, og abonner deretter adressen på emnet over HTTPS: OneUptime bekrefter abonnementet. | Emnets ARN, i **ARN-er for Amazon SNS-emner**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: adressen som Post URL, med Delivered, Bounced, Dropped og Spam Reports, og **Signed Event Webhook Requests** slått på. | **Verification Key** som SendGrid viser. |
| Mailgun | **Sending > Webhooks**: adressen for Delivered Messages, Permanent Failure og Spam Complaints. | **HTTP webhook signing key**. |
| Postmark | Serverens **Webhooks**: adressen med et eget brukernavn og passord i seg, for eksempel `https://name:password@oneuptime.example.com/...`, for Delivery, Bounce og Spam Complaint. | Det samme brukernavnet og passordet. |
| Resend | **Webhooks**: adressen, for `email.delivered`, `email.bounced`, `email.suppressed`, `email.failed` og `email.complained`. | Webhookens **Signing Secret**, som begynner med `whsec_`. |

En hendelse som ikke er signert med det du lagret, avvises, og det samme gjør hver hendelse fra en e-posttjeneste uten noe lagret: Serverens logg sier hvorfor, én gang i minuttet. Signeringsnøkkelen til Mailgun, signeringshemmeligheten til Resend og passordet til Postmark lagres kryptert. Verifiseringsnøkkelen til SendGrid er en offentlig nøkkel, og ARN-en til et emne er ingen hemmelighet.

## Få beskjed når e-post eller sondene stopper

Når e-posten fra serveren slutter å virke, ingen globale sonder rapporterer lenger, en global sonde kommer på etterskudd (monitorene sjekkes, eller nettverksenhetene polles, sjeldnere enn innstilt), eller App-replikaene slutter å gi sondene arbeidet sitt (de avviser de fleste forespørslene deres om arbeid i flere minutter), gir OneUptime hovedadministratorene beskjed, og én gang til når alt er i orden. En server der alle sondene er egendefinerte, får også beskjed om App-replikaene. Velg hvor i kortet **Varslinger om brudd** under **OneUptime-tilstand** i Admin Dashboard:

- **Push til hovedadministratorenes enheter** sender en push-varsling til hver enhet der en hovedadministrator er logget inn i OneUptime-appen. Den er på til du slår den av.
- **Send SMS til dette nummeret** sender en SMS gjennom serverens egne SMS-innstillinger.
- **E-post for administratorvarslinger** får beskjed om alt unntatt e-posten selv.
- Når ingen av disse tar imot en melding, for eksempel på en ny server der push ennå ikke når noen enhet, får hver hovedadministrators egen e-postadresse den, med mindre den handler om e-post.

En melding går aldri gjennom kanalen som stoppet, så en melding om e-post sendes aldri på e-post, og aldri gjennom en kanal serveren ikke kan sende gjennom akkurat nå. At noe virker igjen, meldes ved OneUptimes neste kontroll, innen 5 minutter. Enhver annen endring venter til det har gått en time siden den siste meldingen om det samme, og noe som forblir ødelagt, meldes én gang om dagen, med hvor lenge. Prosjektmedlemmer får bare beskjed når prosjektet deres er lagt til under **Varslingsmål** nedenfor.

En melding om App-replikaene nevner dem, sier hvor lenge de har avvist sondenes arbeid, og hvor mange sonder. At de deler ut arbeidet igjen, meldes først når ingen har avvist på en halvtime, så en replika som stadig stopper og starter, meldes bare én gang. OneUptime-tilstand i Admin-dashbordet viser dem under **Arbeidsfordeling til sonder**, med når det begynte, i tidssonen din og i tidsformatet ditt.

En [egendefinert varslingskanal](/docs/self-hosted/custom-notification-channels#når-en-kanal-slutter-å-levere) som er på og slutter å levere tilkallinger, meldes også, **E-post for administratorvarslinger** inkludert, og én gang til når kanalene leverer igjen. Meldingen nevner kanalen og hvorfor, for eksempel HTTP 503, aldri URL-en dens.

OneUptime gir dem også beskjed, på samme måte, når en global Runner slutter å sende heartbeats. Meldingen nevner den som gikk offline, eller sier hvor mange som gjorde det, og om runbook-trinn fortsatt kjører på en annen global Runner. En global Runner regnes som offline når den ikke har sendt heartbeat på 5 minutter, aldri for minuttene OneUptime selv var nede, og som tilbake når den sender heartbeat igjen, tidligst 6 minutter etter at den gikk offline, så en som stadig stopper og starter, meldes bare én gang. Se [Når en global Runner slutter å sende heartbeats](/docs/runbooks/agents#når-en-global-runner-slutter-å-sende-heartbeats).

OneUptime gir dem også beskjed, på samme måte, når en global sonde slutter å rapportere mens en annen fortsatt rapporterer, og én gang til når alle rapporterer igjen. Meldingen nevner sonden, sier hvor lenge den ikke har rapportert, og hvor mange av monitorene dens ingen annen sonde sjekker. En global sonde regnes som stoppet når den ikke har rapportert på 3 minutter, aldri for minuttene OneUptime selv var nede, og hver av dem nevnes én gang når den stopper, og deretter én gang om dagen så lenge den er stoppet. En som ingen monitor bruker, og som stoppet for mer enn 30 dager siden, meldes ikke i det hele tatt. OneUptime-tilstand i Admin-dashbordet nevner hver av dem, med når den sist rapporterte, i tidssonen din og i tidsformatet ditt. Se [Undersøk en frakoblet sonde](/docs/probe/custom-probe#undersøk-en-frakoblet-sonde).

Serverens egne SMS-er, telefonanrop, push-varslinger, WhatsApp og Telegram meldes også når de slutter å gå ut, aldri gjennom den som stoppet. En melding om SMS eller anrop gir Twilios feilkode og hva den betyr.

Serverens egne Slack- og Microsoft Teams-apper meldes også når en av dem slutter å virke for alle prosjekter, for eksempel når Slack avviser klient-ID-en eller hemmeligheten til Slack-appen, eller klienthemmeligheten til Microsoft Teams-appen har utløpt. Bare en app som har virket før, meldes: en som ikke er satt opp, bare er delvis satt opp eller aldri har virket, forblir et funn i OneUptime-tilstand. Meldingen sier hva som stoppet appen, aldri en hemmelighet, og en annen sier når den virker igjen. Se [Når OneUptime-tilstand sier at Slack-appen ikke fungerer](/docs/self-hosted/slack-integration#når-oneuptime-tilstand-sier-at-slack-appen-ikke-fungerer) og [Når OneUptime-tilstand sier at Microsoft Teams-appen ikke fungerer](/docs/self-hosted/microsoft-teams-integration#når-oneuptime-tilstand-sier-at-microsoft-teams-appen-ikke-fungerer).

En sikkerhetskopi som feiler, eller ingen tatt på en uke, meldes også, slik **Serveroppsett** i Admin-dashbordet sier det, og det samme gjør alt annet OneUptime-tilstand finner som må rettes: når to sjekker har sett det, én gang om dagen så lenge det står, og når det er rettet, med hvor lenge det varte. Når de planlagte sikkerhetskopiene i Enterprise Edition stopper, sier meldingen hvorfor, og når en hovedadministrator har slått dem av, sendes den én gang, ikke hver dag. Det en kapasitets-e-post allerede har fortalt hver hovedadministrator, sendes ikke til dem på e-post igjen.

Under valgene sine lister kortet opp alt det melder, når det sist gjorde det, og hvor den neste meldingen går. Det sier hvor mange enheter push når, og advarer når ingen ville fått beskjed om at e-posten stoppet. **Send test** sender en test gjennom hver valgte vei, og sier hva hver av dem gjorde.

Når OneUptime selv stopper, eller PostgreSQL-en dens gjør det, går det ikke ut noen varsling om brudd. [La den sende et heartbeat](/docs/self-hosted/monitor-oneuptime#før-du-begynner) til en annen OneUptime eller til OneUptime Cloud for å få vite det.

### Et ukentlig sammendrag

Mandag morgen, mellom 08:00 og 09:00 etter serverens tid, får hver hovedadministrator og **E-post for administratorvarslinger** én e-post som oppsummerer uken i OneUptime-tilstand:

- hver dags poengsum for tilstanden: andelen av dagens sjekker som ikke fant noe å rette;
- det som fortsatt er åpent, og det som åpnet og forsvant i løpet av uken, det som må rettes først og deretter det som har vart lengst: fem av dem, hver med en lenke til siden der det rettes, og en lenke til OneUptime-tilstand for resten;
- det som går tom innen 30 dager i dagens tempo, for eksempel en ClickHouse-disk eller minnet til Valkey;
- en nyere utgivelse av OneUptime, når en er kommet.

Den sendes bare når det er noe å si: En uke uten noe åpent, ingenting som åpnet eller forsvant, og ingenting som går tom, sender ingenting. For å stoppe den slår du av **Ukentlig tilstandssammendrag** på kortet **Varslinger om brudd**. Til en hovedadministrator har valgt, er den på for en selvhostet server og av på OneUptime Cloud.

### Send dem et annet sted også

Under **Varslingsmål**, nedenfor kortet **Varslinger om brudd**, legger du til opptil 10 steder hver varsling om brudd også går til, slik at de som passer på OneUptime, hører om det der de allerede jobber:

- **Webhook**: hver hendelse sendes som JSON til URL-en, signert med en delt hemmelighet. Se [Hendelsene til en webhook](#hendelsene-til-en-webhook).
- **Slack** og **Microsoft Teams**: en kanals innkommende webhook, eller URL-en til en Teams-arbeidsflyt som poster til en kanal. Meldingen sier det samme som e-posten, med lenker til OneUptime-tilstand og til veiledningen.
- **PagerDuty**: integrasjonsnøkkelen for Events API v2 til en tjeneste, i regionen US eller EU. Hvert problem åpner én hendelse, som løses når problemet er over.
- **Opsgenie**: nøkkelen til en API-integrasjon for et team, i regionen US eller EU. Hvert problem åpner ett varsel, som lukkes når problemet er over.
- **En annen OneUptime eller OneUptime Cloud**: URL-en dens og en API-nøkkel for prosjektet det skal åpnes varsler i.
- **Et prosjekt på denne serveren**.

Et mål får vite hva som må rettes, og når det er over. En advarsel om at en grense er nær, som en disk som er 80 % full, går bare til hovedadministratorene, på e-post.

Velg heller en annen OneUptime eller OneUptime Cloud enn et prosjekt på denne serveren. Når denne serveren er nede, er et prosjekt på den også nede, og det tilkaller vakten sin gjennom serverens egen e-post, SMS, anrop og push. Derfor får et prosjekt på denne serveren aldri en melding om det som ville hindret det i å tilkalle: serverens e-post, SMS, anrop, push, WhatsApp, Telegram, Microsoft Teams-app, egendefinerte varslingskanaler, bakgrunnsarbeid, Valkey- eller PostgreSQL-tilkoblinger.

Et OneUptime-prosjekt får et varsel for hvert problem, med prosjektets mest alvorlige alvorlighetsgrad for varsler som ikke er arkivert, merket med `oneuptime-server`, slik at prosjektets vaktregler for varsler kan tilkalle den de angir for den etiketten. Oppgi ID-en til en vaktpolicy for å tilkalle den policyen også. Varselet løses når problemet er over. Løser noen det før det, åpner den neste påminnelsen, senest en dag senere, et nytt. API-nøkkelen til et prosjekt i et annet OneUptime trenger tillatelsene **Prosjektmedlem** og **Create Label**, den andre for å opprette etiketten.

Et mål som ikke tar imot en melding, hindrer ingen andre i å få den. Når ett mål har tatt imot den, får ikke hovedadministratorenes egen e-post den. En løsning som et mål ikke tar imot, sendes på nytt 5 minutter senere. **Send test** i raden til et mål sender det en test, som løses med en gang der den åpner en hendelse eller et varsel, og sier om den kom frem og, hvis ikke, hva mottakeren svarte. Den sier også når et varsel måtte åpnes uten etiketten sin eller uten vaktpolicyen sin, fordi den er arkivert eller borte. Et slikt varsel tilkaller kanskje ingen, så hovedadministratorenes egen e-post får også meldingen.

Når du sletter eller slår av noe som ikke virker, for eksempel en global sonde, er problemet også over: hvert mål løser det det har åpent om det, og sier hvorfor. Ingen får beskjed om at det virker igjen.

#### Hendelsene til en webhook

Hver hendelse er en `POST` med JSON:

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

- `event` er `opened`, `reminder` (én gang om dagen så lenge problemet varer), `cleared` eller `test`.
- `findingKey` angir problemet: et funn i OneUptime-tilstand, eller `outage:` og det som stoppet, for eksempel `outage:email`.
- `level` er `fix` eller `warn`. `fix` sier hva som skal gjøres, og er tomt når `words` sier det.
- `adminUrl` åpner siden der problemet rettes, eller OneUptime-tilstand. `guideUrl` åpner veiledningen for det, eller er `null`.
- Headeren `X-OneUptime-Event` angir også hendelsen, for eksempel `server-alert.opened`.
- Headeren `X-OneUptime-Signature` er `sha256=` og HMAC-SHA256 av innholdet, i heksadesimal, med den delte hemmeligheten som nøkkel. Kontroller den mot innholdet slik det kom frem, før du handler på hendelsen:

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

Svar med en 2xx så snart du har hendelsen. En mottaker som svarer 429 eller en 5xx, får den på nytt, høyst to ganger, etter 1 sekund og deretter 2, eller etter sin `Retry-After` når den oppgir en, opptil 5 sekunder.

## Feilsøking

En test-e-post som ikke blir sendt, sier hvorfor. For all annen e-post åpner du fanen **E-post** under **Prosjektinnstillinger > Varslinger > Varslingslogger** og velger **Vis statusmelding** i raden.

:::details "Amazon SES needs a verified identity in …"
**E-post fra**, eller domenet til adressen, er ikke verifisert i regionen som er satt i konfigurasjonen, eller kontoen er i SES-sandboxen og mottakeren er ikke verifisert. Verifiser den i den regionen, eller be om produksjonstilgang.
:::

:::details "Amazon SES does not recognize the access key" eller "did not accept the request's signature"
Kontroller **Tilgangsnøkkel-ID**, at nøkkelen er aktiv i IAM, og at **Hemmelig tilgangsnøkkel** er den som ble opprettet sammen med den. En signatur avvises også når klokken på serveren går feil.
:::

:::details "The access key may not send with Amazon SES"
Policyen til IAM-brukeren tillater ikke `ses:SendEmail` på identiteten din. Legg til policyen ovenfor.
:::

:::details "This server has no AWS credentials"
Serveren logger inn med IAM-rollen sin, men AWS gir den ingen legitimasjon. Kjør den som rollen, slik [Logg inn med serverens IAM-rolle](#logg-inn-med-serverens-iam-rolle) viser, og start deretter OneUptimes poder eller oppgaver på nytt: en pod får rollens innstillinger når den starter. I Docker på Amazon EC2 sier meldingen også når hop-grensen for instansmetadataene er for lav.
:::

:::details "This server's IAM role may not send with Amazon SES" eller "did not let this server assume the role"
Rollens policy tillater ikke `ses:SendEmail` på identiteten din: legg til policyen ovenfor. Eller, på Amazon EKS, tillater ikke rollens tillitspolicy `sts:AssumeRoleWithWebIdentity` for klyngens OIDC-leverandør og OneUptimes tjenestekonto.
:::

:::details "This role lets OneUptime sign in without this config's external ID" eller "This role is in this OneUptime's own AWS account"
OneUptime sender ikke gjennom rollen, slik [Logg inn med en IAM-rolle i AWS-kontoen din](#logg-inn-med-en-iam-rolle-i-aws-kontoen-din) beskriver. Legg betingelsen `sts:ExternalId` som konfigurasjonens **Sett opp rollen i AWS** viser, til rollens tillitspolicy, eller opprett rollen i din egen AWS-konto, og send deretter en test-e-post.
:::

:::details "Mailgun has no domain … in its US region"
Domenet er ikke i regionen konfigurasjonen sender til. Kontroller **Domene**, og sett **Region** til `EU` hvis domenet ble opprettet der.
:::

:::details "is not a confirmed sender signature in Postmark" eller "is not a verified domain in Resend"
Bekreft **E-post fra** som avsender, eller verifiser domenet, i leverandørens dashbord.
:::

:::details "did not accept the API key" eller "did not accept the server API token"
Kontroller nøkkelen i konfigurasjonen: SendGrids må ha tilgang til Mail Send, Mailguns sendenøkkel virker bare for sitt eget domene, Postmark trenger serverens token, og Resends må ha tilgang til å sende.
:::

## Neste steg

:::cards
- [SMTP](/docs/emails/smtp): Send i stedet gjennom din egen e-postserver eller Microsoft 365.
- [Abonnenter og kunngjøringer](/docs/status-pages/subscribers): Send e-posten til abonnentene på en statusside via en SMTP-konfigurasjon i prosjektet.
:::
