# Provider email

Invia la posta di OneUptime tramite l'API HTTPS di un provider email invece che tramite un server SMTP: Amazon SES, SendGrid, Mailgun, Postmark o Resend. Un progetto ne sceglie uno per una configurazione SMTP, e un'installazione self-hosted può inviare tutta la propria posta tramite uno di essi. L'API si raggiunge tramite HTTPS sulla porta 443, quindi la posta parte anche dalle reti che bloccano le porte SMTP, e la chiave di ogni provider viene memorizzata cifrata.

:::cards
- [Amazon SES](#amazon-ses): Una chiave di accesso IAM, un ruolo IAM del tuo account AWS o il ruolo IAM del server stesso, e la regione in cui è verificato il tuo mittente.
- [SendGrid](#sendgrid): Una chiave API con accesso a Mail Send.
- [Mailgun](#mailgun): Una chiave API, il dominio di invio e la sua regione.
- [Postmark](#postmark): Il token API del server.
- [Resend](#resend): Una chiave API con accesso all'invio.
- [Variabili d'ambiente](#impostare-le-mail-del-server-con-variabili-dambiente): Imposta l'e-mail di un server self-hosted dai values di Helm o da `config.env`.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Cosa significa il rifiuto di ciascun provider.
:::

## Scegliere un provider

:::tabs
@tab Progetto
In **Impostazioni del progetto > Notifiche > Canali di notifica**, apri **Altre impostazioni** e fai clic su **Crea: Configurazione SMTP** nella scheda **Configurazioni SMTP personalizzate**. Nel passaggio **Provider**, inserisci un **Nome** e scegli il provider. Il passaggio successivo chiede le impostazioni di quel provider, e il passaggio **Mittente** l'**Email mittente** e il **Nome mittente**. Una volta salvata la configurazione, **Invia e-mail di prova** sulla sua riga verifica che funzioni.
@tab Istanza self-hosted
Nell'Admin Dashboard, apri **Impostazioni**, poi **Notifiche > E-mail**. Nella scheda **Impostazioni del server e-mail**, fai clic su **Modifica server** e scegli il provider come **Tipo di server email**. Sotto compare la scheda del provider, ad esempio **Impostazioni Amazon SES**: fai clic sul suo pulsante di modifica, ad esempio **Modifica Amazon SES**, e compila le impostazioni del provider e il passaggio **Mittente**. Finché manca qualcosa, la scheda dice cosa manca, e ogni e-mail viene rifiutata indicando l'impostazione da compilare. Un server distribuito da codice può invece impostarle con variabili d'ambiente: vedi [Impostare l'e-mail del server con variabili d'ambiente](#impostare-le-mail-del-server-con-variabili-dambiente).
:::

| Provider | Cosa chiede | Dove invia OneUptime |
| --- | --- | --- |
| Amazon SES | ID chiave di accesso, Chiave di accesso segreta, Regione | `https://email.<region>.amazonaws.com` (API SES v2) |
| SendGrid | Chiave API | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | Chiave API, Dominio, Regione | `https://api.mailgun.net` o `https://api.eu.mailgun.net` |
| Postmark | Token API del server | `https://api.postmarkapp.com/email` |
| Resend | Chiave API | `https://api.resend.com/emails` |

Ogni e-mail viene inviata con la sua parte di testo, e le sue immagini (il logo di OneUptime, gli screenshot) come allegati inline. Quando un provider limita la velocità con cui invii, o ha un errore dalla sua parte, OneUptime riprova dopo l'attesa richiesta dal provider; qualsiasi altro rifiuto viene conservato nei log di notifica, con la risposta del provider.

## Amazon SES

:::steps
### Verificare il mittente

Nella [console di Amazon SES](https://console.aws.amazon.com/ses/), nella regione da cui invierai, verifica in **Identities** l'indirizzo da cui invii o il suo dominio. Finché il tuo account è nella sandbox di SES, verifica anche ogni destinatario, oppure richiedi l'accesso in produzione.

### Creare una chiave di accesso

Crea un utente IAM per OneUptime con una policy che consenta `ses:SendEmail` sulla tua identità, poi crea una chiave di accesso per quell'utente:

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

Un'installazione self-hosted su AWS può fare a meno della chiave e [accedere con il ruolo IAM del server](#accedere-con-il-ruolo-iam-del-server), con la stessa policy. Anche la configurazione di un progetto può farne a meno e [accedere con un ruolo IAM del tuo account AWS](#accedere-con-un-ruolo-iam-del-tuo-account-aws).

### Compilare il passaggio Amazon SES

Lascia **Chiave di accesso** come **Tipo di autenticazione** e inserisci l'**ID chiave di accesso**, la **Chiave di accesso segreta** e la **Regione** in cui è verificata la tua identità, ad esempio `us-east-1`.
:::

### Accedere con il ruolo IAM del server

Un'installazione self-hosted può inviare le proprie e-mail come un ruolo IAM, senza alcuna chiave di accesso memorizzata in OneUptime: su AWS, il ruolo che AWS assegna al server; altrove, un ruolo a cui accede con IAM Roles Anywhere. Le credenziali scadono nel giro di ore, e OneUptime ne ottiene di nuove prima che scadano. Vale solo per le e-mail del server stesso: il ruolo del server è l'identità AWS del server stesso, non quella di un progetto. La configurazione Amazon SES di un progetto accede con una chiave di accesso, oppure con [un ruolo IAM del tuo account AWS](#accedere-con-un-ruolo-iam-del-tuo-account-aws).

Assegna al ruolo la policy indicata sopra, poi esegui OneUptime con quel ruolo:

:::tabs
@tab Amazon EKS
Con i ruoli IAM per gli account di servizio, crea il ruolo con una policy di attendibilità per il provider OIDC del tuo cluster, e fai creare al chart Helm un account di servizio con l'ARN del ruolo. I pod app e worker di OneUptime vengono eseguiti con quell'account:

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

Con EKS Pod Identity, crea invece un'associazione Pod Identity tra il ruolo e quell'account di servizio, e ometti l'annotazione.
@tab Amazon ECS
Imposta il ruolo come **Task role** della definizione di task di OneUptime.
@tab Amazon EC2
Collega il ruolo all'istanza come suo profilo dell'istanza. Con OneUptime in Docker sull'istanza, porta a 2 il limite di hop dei metadati dell'istanza, così che i container possano raggiungerli:

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
Fuori da AWS, sui tuoi server o in un altro cloud, il server accede come un ruolo tramite IAM Roles Anywhere, che scambia un certificato X.509 con le credenziali del ruolo. In IAM Roles Anywhere, crea un trust anchor per la tua autorità di certificazione e un profilo per il ruolo. Poi metti l'helper delle credenziali di AWS, `aws_signing_helper`, in una cartella insieme al certificato, alla sua chiave privata e a un file di configurazione AWS il cui profilo esegue l'helper come suo `credential_process`:

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

Con Docker Compose, monta la cartella in sola lettura e indica il file e il profilo in `docker-compose.override.yml`, accanto a `docker-compose.yml`:

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

Con il chart Helm, monta la configurazione, il certificato e la sua chiave da un Secret con `extraVolumes` ed `extraVolumeMounts`, imposta `AWS_CONFIG_FILE` e `AWS_PROFILE` con `extraEnv` e metti l'helper in un'immagine costruita su quella di OneUptime: un Secret contiene al massimo 1 MB. OneUptime esegue l'helper senza shell, dal suo percorso completo, per al massimo 30 secondi, e solo da un file di configurazione che non può modificare: un file in cui potrebbe scrivere viene rifiutato.
:::

Poi, nell'Admin Dashboard, fai clic su **Modifica Amazon SES**, scegli **Ruolo IAM di questo server** come **Tipo di autenticazione** e inserisci la **Regione**. Il salvataggio rimuove qualsiasi chiave di accesso memorizzata prima.

OneUptime cerca le credenziali del server dove le cercano gli SDK di AWS, in quest'ordine: `AWS_ACCESS_KEY_ID` e `AWS_SECRET_ACCESS_KEY` nel suo ambiente, il profilo AWS indicato da `AWS_PROFILE`, `AWS_CONFIG_FILE` o `AWS_SHARED_CREDENTIALS_FILE` (le sue chiavi o il suo `credential_process`), un token di identità web (`AWS_ROLE_ARN` e `AWS_WEB_IDENTITY_TOKEN_FILE`), l'endpoint delle credenziali dei container di Amazon ECS ed EKS Pod Identity, poi il servizio di metadati dell'istanza di EC2 (IMDSv2). Se nessuna delle tre è impostata, OneUptime non legge alcun file di configurazione AWS.

### Accedere con un ruolo IAM del tuo account AWS

La configurazione Amazon SES di un progetto può accedere con un ruolo IAM del tuo account AWS, così in OneUptime non viene memorizzata alcuna chiave. OneUptime accede al ruolo con la propria identità AWS e un ID esterno che usano solo le e-mail del tuo progetto, e ogni sessione dura un'ora. Dai al ruolo la policy qui sopra e una policy di attendibilità che faccia entrare l'account AWS di OneUptime con quell'ID esterno:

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

Nel passaggio **Amazon SES** della configurazione, scegli **Ruolo IAM del tuo account AWS** come **Tipo di autenticazione**. Sotto l'**ARN del ruolo**, **Configura il ruolo in AWS** mostra l'**ID esterno** del tuo progetto e questa policy di attendibilità con l'account di OneUptime e il tuo ID, pronta da copiare. Crea il ruolo con essa, inserisci il suo **ARN del ruolo** e la **Regione**, poi fai clic su **Invia e-mail di prova** nella riga della configurazione. Il salvataggio del ruolo rimuove qualsiasi chiave di accesso memorizzata prima.

OneUptime verifica il ruolo prima di inviare tramite esso, e non accede mai a:

- Un ruolo la cui policy di attendibilità non richiede l'ID esterno del tuo progetto: qualsiasi progetto che ne conosce l'ARN potrebbe inviare e-mail tramite il tuo account. Aggiungi la condizione `sts:ExternalId` e invia un'e-mail di prova, che verifica di nuovo il ruolo subito. La verifica avviene circa una volta al giorno, e compare nel CloudTrail del ruolo come un `AccessDenied` per `sts:AssumeRole`.
- Un ruolo dell'account AWS di OneUptime stesso, qualunque cosa dica la sua policy di attendibilità. Per inviare le e-mail del server stesso tramite l'account in cui gira, usa invece [il ruolo IAM del server](#accedere-con-il-ruolo-iam-del-server).

L'ID esterno è proprio del tuo progetto e non è un segreto. I ruoli IAM di Cloud Connect ne usano un altro, quindi un ruolo creato per l'uno non viene mai usato dall'altro. Un server senza un'identità AWS propria, né una chiave di accesso di Cloud Connect né credenziali AWS, non può accedere a nessun ruolo, e il passaggio lo dice.

## SendGrid

In SendGrid, apri **Settings > API Keys**, crea una chiave con accesso a **Mail Send** e verifica l'indirizzo da cui invii (Single Sender Verification) o il suo dominio (Domain Authentication). Inserisci la chiave come **Chiave API** nel passaggio **SendGrid**.

## Mailgun

In Mailgun, aggiungi e verifica il tuo dominio di invio, ad esempio `mg.example.com`, poi crea una chiave di invio per quel dominio, oppure usa la chiave API del tuo account. Nel passaggio **Mailgun**, inserisci la **Chiave API** e il **Dominio**, e scegli la **Regione** in cui è stato creato il dominio: `EU` per un dominio nella regione UE di Mailgun, `US` per gli altri. L'**Email mittente** deve essere un indirizzo di quel dominio. Un dominio sandbox invia solo ai suoi destinatari autorizzati.

## Postmark

In Postmark, apri il server che invia, poi la sua scheda **API Tokens**, e copia il token API del server: un token dell'account non invia. Inseriscilo come **Token API del server** nel passaggio **Postmark**. L'**Email mittente** deve essere una firma mittente confermata, oppure un indirizzo di un dominio verificato. Finché Postmark non approva il tuo account, invia solo a indirizzi del tuo dominio.

## Resend

In Resend, aggiungi e verifica il tuo dominio in **Domains**, poi crea in **API Keys** una chiave API con accesso all'invio. Inseriscila come **Chiave API** nel passaggio **Resend**, con un'**Email mittente** del tuo dominio verificato. Il dominio di test di Resend invia solo al tuo indirizzo.

## Impostare l'e-mail del server con variabili d'ambiente

Un server self-hosted distribuito da codice può partire inviando già e-mail, senza nulla da configurare a mano: imposta le sue impostazioni e-mail con variabili d'ambiente, da Terraform o da ciò che distribuisce OneUptime. Non appena `GLOBAL_EMAIL_SERVER_TYPE` è impostata, il server invia le proprie e-mail come descrivono le variabili. Le impostazioni salvate nell'Admin Dashboard in **Impostazioni**, poi **Notifiche > E-mail**, non vengono usate, e quella pagina mostra queste in sola lettura, ogni campo con la variabile che lo imposta. Lascia vuota `GLOBAL_EMAIL_SERVER_TYPE` per configurare invece l'e-mail nell'Admin Dashboard. Le configurazioni SMTP dei progetti non cambiano.

| Variabile | Valore Helm | Che cosa contiene |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` o `resend`. Solo quando è impostata OneUptime legge le altre variabili |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | L'indirizzo da cui parte ogni e-mail |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | Il nome con cui parte ogni e-mail. Obbligatorio per `custom-smtp` e `sendgrid` |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (anche quando è vuota), oppure `microsoft-graph` per inviare tramite Microsoft Graph con l'app OAuth |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | Il server di posta, ad esempio `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | La sua porta, ad esempio `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` per inviare solo su una connessione cifrata con un certificato valido, oppure `false` (anche quando è vuota) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (anche quando è vuota), `oauth` o `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | La casella con cui accedere, anche per `oauth`. Lasciala vuota insieme alla password per inviare senza accedere |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`, oppure un Secret indicato in `email.existingSecret.name` | La sua password |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (anche quando è vuota) o `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | Il client ID dell'app OAuth |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`, oppure un Secret indicato in `email.existingSecret.name` | Il suo client secret; per `jwt-bearer`, la sua chiave privata in formato PEM |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | Il suo URL del token |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | Il suo scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`, oppure un Secret indicato in `email.existingSecret.name` | La chiave API di SendGrid |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (anche quando è vuota), oppure `server-iam-role` per accedere con il ruolo IAM del server |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | L'ID della chiave di accesso |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`, oppure un Secret indicato in `email.existingSecret.name` | La sua chiave di accesso segreta |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | La regione in cui è verificato il tuo mittente, ad esempio `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`, oppure un Secret indicato in `email.existingSecret.name` | La chiave API di Mailgun |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | Il dominio di invio, ad esempio `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (anche quando è vuota) o `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`, oppure un Secret indicato in `email.existingSecret.name` | Il token API del server di Postmark |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`, oppure un Secret indicato in `email.existingSecret.name` | La chiave API di Resend |

Vengono usate solo le variabili che il tipo di server legge: le `GLOBAL_EMAIL_SMTP_` per `custom-smtp`, e quelle proprie di un provider per quel provider. Il log del server e l'Admin Dashboard indicano ogni altra variabile impostata, come non usata.

Con Helm, impostale sotto `email` nei tuoi values. Per tenere la password o la chiave fuori dai values che Helm salva con ogni release, mettila in un Secret tuo e indica quel Secret in `email.existingSecret.name`. Il chart la legge dalla chiave indicata in `email.existingSecret.key`, altrimenti dalla chiave che porta il suo nome: `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` o `resendApiKey`.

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

Il chart rifiuta altri valori di `email` senza `email.serverType`, impostazioni senza la password o la chiave che leggono, una password o una chiave indicata sia nei values sia in un Secret, e un Secret da cui le impostazioni non leggono nulla. Con Terraform, imposta gli stessi valori su un `helm_release`, con la password o la chiave come valore sensibile.

Con Docker Compose, imposta le voci `GLOBAL_EMAIL_` in `config.env`, poi esegui `npm run start` per ricreare i container.

OneUptime legge le variabili all'avvio. Se una è errata, per esempio una porta che non è un numero o una password mancante, il server non invia e-mail finché non viene corretta; il log del server, le impostazioni e-mail dell'Admin Dashboard e la checklist in `/admin/setup` indicano la variabile. Password e chiavi non vengono mai mostrate. Per cambiare le impostazioni, modifica le variabili e riavvia OneUptime: l'Admin Dashboard non le modifica.

## Vedere che cosa ha inviato il server

Su un server self-hosted, **Impostazioni > Notifiche > E-mail** nell'Admin Dashboard termina con la scheda **Log delle email**. Elenca ogni email che il server ha inviato con le proprie impostazioni e che non appartiene a nessun progetto, come un ripristino della password, un link di accesso o un invito, e ogni email che non è riuscito a inviare, anche quelle di un progetto: a chi è andata, quando, che cosa era e che cosa ha risposto il servizio di posta.

- Attiva **Solo email non riuscite** per vedere solo le email che non sono partite.
- L'email di un progetto che è partita si trova nei log di quel progetto, non qui. Una inviata tramite il server di posta di un progetto non è mai qui.
- Il log non conserva mai il messaggio stesso, perché un ripristino della password o un link di accesso fa entrare chiunque lo abbia. Un link nell'oggetto viene conservato come `[link]`.
- Solo gli amministratori principali possono leggerlo. Ogni email viene conservata per 30 giorni.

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

## Essere avvisati quando l'email o le sonde si fermano

Quando l'email del server smette di funzionare, nessuna sonda globale invia più dati, una sonda globale resta indietro (i suoi monitor vengono controllati, o i suoi dispositivi di rete interrogati, meno spesso di quanto impostato) o le repliche App smettono di affidare il lavoro alle sonde (ne respingono la maggior parte delle richieste di lavoro per minuti), OneUptime avvisa gli amministratori principali, e ancora una volta quando tutto è a posto. Un server le cui sonde sono tutte personalizzate viene avvisato anche delle repliche App. Scegli dove nella scheda **Notifiche di interruzione** della stessa pagina:

- **Push sui dispositivi degli amministratori principali** invia una notifica push a ogni dispositivo su cui un amministratore principale ha effettuato l'accesso all'app OneUptime. È attivo finché non lo disattivi.
- **Invia SMS a questo numero** invia un SMS tramite le impostazioni SMS del server.
- The **Admin Notification Email** hears about everything but email itself.
- When none of these takes a message, such as on a new server whose push reaches no device yet, each master admin's own email address gets it, unless it is about email.

A message never goes through the channel that stopped, so a message about email never goes by email, and never through a channel the server can't send through right now. A change is told at most once an hour for each, and a thing that stays broken once a day, with for how long. Project members are never told.

Un messaggio sulle repliche App le nomina, dice da quanto tempo rifiutano il lavoro alle sonde e a quante sonde. Che distribuiscono di nuovo il lavoro viene detto solo quando nessuna ha rifiutato per mezz'ora, così una replica che si ferma e riparte di continuo viene segnalata una volta sola. Integrità di OneUptime nel Pannello amministratore le elenca sotto **Distribuzione del lavoro alle sonde**, con quando è cominciato, nel tuo fuso orario e nel tuo formato dell'ora.

A [custom notification channel](/docs/self-hosted/custom-notification-channels#when-a-channel-stops-delivering) that is on and stops delivering pages is told of too, the **E-mail di notifica admin** included, and once more when the channels deliver again. The message names the channel and why, such as HTTP 503, never its URL.

OneUptime tells them too, the same way, when a global Runner stops heartbeating. The message names the one that went offline, or says how many did, and whether runbook steps still run on another global Runner. A global Runner counts as offline once it has not heartbeated for 5 minutes, never for the minutes OneUptime itself was down, and as back once it heartbeats again, 6 minutes after it went offline at the soonest, so one that keeps stopping and starting is told of once. See [When a global Runner stops heartbeating](/docs/runbooks/agents#when-a-global-runner-stops-heartbeating).

OneUptime tells them too, the same way, when a global probe stops reporting while another still reports, and once more when they all report again. The message names the probe, says for how long it has not reported, and how many of its monitors no other probe checks. A global probe counts as stopped once it has not reported for 3 minutes, never for the minutes OneUptime itself was down, and each one is named once when it stops, then once a day while it stays stopped. One that no monitor uses and that stopped more than 30 days ago is not told of at all. OneUptime Health in the Admin Dashboard names each one, with when it last reported, in your time zone and on your clock. See [Diagnosing a Disconnected Probe](/docs/probe/custom-probe#diagnosticare-una-sonda-disconnessa).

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

## Risoluzione dei problemi

Un'e-mail di prova che non parte dice perché. Per qualsiasi altra e-mail, apri la scheda **E-mail** di **Impostazioni del progetto > Notifiche > Log di notifica** e seleziona **Visualizza messaggio di stato** sulla sua riga.

:::details "Amazon SES needs a verified identity in …"
L'**Email mittente**, o il suo dominio, non è verificato nella regione impostata nella configurazione, oppure l'account è nella sandbox di SES e il destinatario non è verificato. Verificalo in quella regione, oppure richiedi l'accesso in produzione.
:::

:::details "Amazon SES does not recognize the access key" o "did not accept the request's signature"
Controlla l'**ID chiave di accesso**, che la chiave sia attiva in IAM e che la **Chiave di accesso segreta** sia quella creata insieme a essa. Una firma viene rifiutata anche quando l'orologio del server non è corretto.
:::

:::details "The access key may not send with Amazon SES"
La policy dell'utente IAM non consente `ses:SendEmail` sulla tua identità. Aggiungi la policy indicata sopra.
:::

:::details "This server has no AWS credentials"
Il server accede con il suo ruolo IAM, ma AWS non gli dà credenziali. Eseguilo con il ruolo, come mostra [Accedere con il ruolo IAM del server](#accedere-con-il-ruolo-iam-del-server), poi riavvia i pod o i task di OneUptime: un pod riceve le impostazioni del suo ruolo all'avvio. In Docker su Amazon EC2, il messaggio dice anche quando il limite di hop dei metadati dell'istanza è troppo basso.
:::

:::details "This server's IAM role may not send with Amazon SES" o "did not let this server assume the role"
La policy del ruolo non consente `ses:SendEmail` sulla tua identità: aggiungi la policy indicata sopra. Oppure, su Amazon EKS, la policy di attendibilità del ruolo non consente `sts:AssumeRoleWithWebIdentity` per il provider OIDC del tuo cluster e l'account di servizio di OneUptime.
:::

:::details "This role lets OneUptime sign in without this config's external ID" oppure "This role is in this OneUptime's own AWS account"
OneUptime non invia tramite il ruolo, come spiega [Accedere con un ruolo IAM del tuo account AWS](#accedere-con-un-ruolo-iam-del-tuo-account-aws). Aggiungi alla policy di attendibilità del ruolo la condizione `sts:ExternalId` che **Configura il ruolo in AWS** mostra nella configurazione, oppure crea il ruolo nel tuo account AWS, poi invia un'e-mail di prova.
:::

:::details "Mailgun has no domain … in its US region"
Il dominio non è nella regione a cui invia la configurazione. Controlla il **Dominio**, e imposta la **Regione** su `EU` se il dominio è stato creato lì.
:::

:::details "is not a confirmed sender signature in Postmark" o "is not a verified domain in Resend"
Conferma l'**Email mittente** come mittente, oppure verifica il suo dominio, nella dashboard del provider.
:::

:::details "did not accept the API key" o "did not accept the server API token"
Controlla la chiave nella configurazione: quella di SendGrid richiede l'accesso a Mail Send, la chiave di invio di Mailgun funziona solo per il proprio dominio, Postmark richiede il token del server, e quella di Resend richiede l'accesso all'invio.
:::

## Passaggi successivi

:::cards
- [SMTP](/docs/emails/smtp): Inviare invece tramite il tuo server di posta o Microsoft 365.
- [Iscritti e annunci](/docs/status-pages/subscribers): Inviare la posta agli iscritti di una pagina di stato con una configurazione SMTP del progetto.
:::
