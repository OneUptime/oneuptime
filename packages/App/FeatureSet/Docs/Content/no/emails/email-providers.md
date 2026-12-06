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

## Få beskjed når e-post eller sondene stopper

Når e-posten fra serveren slutter å virke, ingen globale sonder rapporterer lenger, en global sonde kommer på etterskudd (monitorene sjekkes, eller nettverksenhetene polles, sjeldnere enn innstilt), eller App-replikaene slutter å gi sondene arbeidet sitt (de avviser de fleste forespørslene deres om arbeid i flere minutter), gir OneUptime hovedadministratorene beskjed, og én gang til når alt er i orden. En server der alle sondene er egendefinerte, får også beskjed om App-replikaene. Velg hvor i kortet **Varslinger om brudd** på samme side:

- **Push til hovedadministratorenes enheter** sender en push-varsling til hver enhet der en hovedadministrator er logget inn i OneUptime-appen. Den er på til du slår den av.
- **Send SMS til dette nummeret** sender en SMS gjennom serverens egne SMS-innstillinger.
- The **Admin Notification Email** hears about everything but email itself.
- When none of these takes a message, such as on a new server whose push reaches no device yet, each master admin's own email address gets it, unless it is about email.

A message never goes through the channel that stopped, so a message about email never goes by email, and never through a channel the server can't send through right now. A change is told at most once an hour for each, and a thing that stays broken once a day, with for how long. Project members are never told.

En melding om App-replikaene nevner dem, sier hvor lenge de har avvist sondenes arbeid, og hvor mange sonder. At de deler ut arbeidet igjen, meldes først når ingen har avvist på en halvtime, så en replika som stadig stopper og starter, meldes bare én gang. OneUptime-tilstand i Admin-dashbordet viser dem under **Arbeidsfordeling til sonder**, med når det begynte, i tidssonen din og i tidsformatet ditt.

A [custom notification channel](/docs/self-hosted/custom-notification-channels#when-a-channel-stops-delivering) that is on and stops delivering pages is told of too, the **E-post for administratorvarslinger** included, and once more when the channels deliver again. The message names the channel and why, such as HTTP 503, never its URL.

OneUptime tells them too, the same way, when a global Runner stops heartbeating. The message names the one that went offline, or says how many did, and whether runbook steps still run on another global Runner. A global Runner counts as offline once it has not heartbeated for 5 minutes, never for the minutes OneUptime itself was down, and as back once it heartbeats again, 6 minutes after it went offline at the soonest, so one that keeps stopping and starting is told of once. See [When a global Runner stops heartbeating](/docs/runbooks/agents#when-a-global-runner-stops-heartbeating).

OneUptime tells them too, the same way, when a global probe stops reporting while another still reports, and once more when they all report again. The message names the probe, says for how long it has not reported, and how many of its monitors no other probe checks. A global probe counts as stopped once it has not reported for 3 minutes, never for the minutes OneUptime itself was down, and each one is named once when it stops, then once a day while it stays stopped. One that no monitor uses and that stopped more than 30 days ago is not told of at all. OneUptime Health in the Admin Dashboard names each one, with when it last reported, in your time zone and on your clock. See [Diagnosing a Disconnected Probe](/docs/probe/custom-probe#undersøk-en-frakoblet-sonde).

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
