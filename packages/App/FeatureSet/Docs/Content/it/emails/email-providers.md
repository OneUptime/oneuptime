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

## Leggere le email respinte e le segnalazioni di spam

Un servizio di posta che accetta un'email non significa che l'email arrivi: una casella eliminata dopo che il suo titolare se n'è andato la respinge più tardi, e un iscritto che non vuole più le email della pagina di stato ne segnala una come spam. Indirizza il servizio di posta del server a OneUptime e li legge entrambi:

- La riga dell'email nel **Log email** del suo progetto passa da **Successo** a **Consegnati**, **Respinto**, con ciò che ha risposto il server di posta del destinatario, o **Segnalato come spam**.
- Un indirizzo respinto entra in **Indirizzi rifiutati dal server di posta** in **Impostazioni > Notifiche > E-mail**, e ne esce appena un'email a quell'indirizzo viene consegnata.
- **Integrità di OneUptime > Consegna** conta ogni email respinta come un'email non consegnata, con il suo codice di risposta SMTP.
- Quando l'email di un avviso di reperibilità viene respinta, l'avviso viene registrato come non consegnato: la policy di reperibilità può quindi avvisare subito il livello successivo, e un indirizzo i cui ultimi avvisi sono stati respinti non conta più come un modo per raggiungere la persona. Vedi [Come i livelli avvisano le persone](/docs/on-call/escalation-rules#come-i-livelli-avvisano-le-persone).
- La scheda **Email respinte e segnalazioni di spam** in **Impostazioni > Notifiche > E-mail** mostra i tassi di email respinte e di segnalazioni delle ultime 24 ore. Integrità di OneUptime avvisa quando il tasso di segnalazioni supera lo 0,1% o il tasso di email respinte raggiunge il 5% (almeno cinque email respinte), i tassi a cui Amazon SES esamina un account, e dice di intervenire allo 0,5% e al 10%, dove SES può sospendere l'account e ogni email fallisce.

Viene letto solo il servizio di posta del server stesso. Un'email inviata tramite il server di posta di un progetto, tramite Microsoft Graph, o prima di questa configurazione resta **Successo**. Un'email che il servizio di posta non ha inviato, o che ha smesso di provare a consegnare (una casella piena, un indirizzo nella sua lista di soppressione), passa a **Errore**, con il motivo del servizio. Conta come non consegnata e non come respinta, e anche il suo avviso di reperibilità viene registrato come non consegnato. Finché il servizio di posta continua a provare, non cambia nulla.

Per configurarlo, copia l'indirizzo del servizio di posta da **URL degli eventi** nella scheda, ad esempio `https://oneuptime.example.com/api/notification/email/events/sendgrid`, poi:

| Servizio di posta | Nel servizio di posta | Salva in **Modifica eventi email** |
| --- | --- | --- |
| Amazon SES | Crea un topic SNS e inviagli le notifiche Bounce, Complaint e Delivery dell'identità o del set di configurazione. In un set di configurazione, scegli anche **Rejects**. Salva prima qui il suo ARN, poi iscrivi l'indirizzo al topic tramite HTTPS: OneUptime conferma l'iscrizione. | L'ARN del topic, in **ARN dei topic Amazon SNS**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: l'indirizzo come Post URL, con Delivered, Bounced, Dropped e Spam Reports, e **Signed Event Webhook Requests** attivo. | La **Verification Key** che SendGrid mostra. |
| Mailgun | **Sending > Webhooks**: l'indirizzo per Delivered Messages, Permanent Failure e Spam Complaints. | La **HTTP webhook signing key**. |
| Postmark | I **Webhooks** del server: l'indirizzo con un nome utente e una password di tua scelta, ad esempio `https://name:password@oneuptime.example.com/...`, per Delivery, Bounce e Spam Complaint. | Lo stesso nome utente e la stessa password. |
| Resend | **Webhooks**: l'indirizzo, per `email.delivered`, `email.bounced`, `email.suppressed`, `email.failed` e `email.complained`. | Il **Signing Secret** del webhook, che inizia con `whsec_`. |

Un evento non firmato con ciò che hai salvato viene rifiutato, e così ogni evento di un servizio di posta per cui non hai salvato nulla: il log del server dice perché, una volta al minuto. La chiave di firma di Mailgun, il segreto di firma di Resend e la password di Postmark sono conservati cifrati. La chiave di verifica di SendGrid è una chiave pubblica, e l'ARN di un topic non è un segreto.

## Essere avvisati quando l'email o le sonde si fermano

Quando l'email del server smette di funzionare, nessuna sonda globale invia più dati, una sonda globale resta indietro (i suoi monitor vengono controllati, o i suoi dispositivi di rete interrogati, meno spesso di quanto impostato) o le repliche App smettono di affidare il lavoro alle sonde (ne respingono la maggior parte delle richieste di lavoro per minuti), OneUptime avvisa gli amministratori principali, e ancora una volta quando tutto è a posto. Un server le cui sonde sono tutte personalizzate viene avvisato anche delle repliche App. Scegli dove nella scheda **Notifiche di interruzione**, in **Integrità di OneUptime** nell'Admin Dashboard:

- **Push sui dispositivi degli amministratori principali** invia una notifica push a ogni dispositivo su cui un amministratore principale ha effettuato l'accesso all'app OneUptime. È attivo finché non lo disattivi.
- **Invia SMS a questo numero** invia un SMS tramite le impostazioni SMS del server.
- L'**E-mail di notifica admin** viene avvisata di tutto tranne che dell'email stessa.
- Quando nessuno di questi accetta un messaggio, per esempio su un server nuovo il cui push non raggiunge ancora nessun dispositivo, lo riceve l'indirizzo email di ogni amministratore principale, a meno che non riguardi l'email.

Un messaggio non passa mai dal canale che si è fermato, quindi un messaggio sull'email non viene mai inviato via email, e mai tramite un canale da cui il server non può inviare in quel momento. Che una cosa funziona di nuovo viene comunicato al controllo successivo di OneUptime, entro 5 minuti. Ogni altro cambiamento attende che sia passata un'ora dall'ultimo messaggio sulla stessa cosa, e una cosa che resta guasta viene comunicata una volta al giorno, con da quanto tempo. I membri di un progetto vengono avvisati solo quando il loro progetto è aggiunto in **Destinazioni degli avvisi**, più sotto.

Un messaggio sulle repliche App le nomina, dice da quanto tempo rifiutano il lavoro alle sonde e a quante sonde. Che distribuiscono di nuovo il lavoro viene detto solo quando nessuna ha rifiutato per mezz'ora, così una replica che si ferma e riparte di continuo viene segnalata una volta sola. Integrità di OneUptime nel Pannello amministratore le elenca sotto **Distribuzione del lavoro alle sonde**, con quando è cominciato, nel tuo fuso orario e nel tuo formato dell'ora.

Viene segnalato anche un [canale di notifica personalizzato](/docs/self-hosted/custom-notification-channels#quando-un-canale-smette-di-consegnare) attivo che smette di consegnare gli avvisi, anche all'**E-mail di notifica admin**, e ancora una volta quando i canali tornano a consegnare. Il messaggio nomina il canale e il motivo, come HTTP 503, mai il suo URL.

OneUptime li avvisa allo stesso modo anche quando un Runner globale smette di inviare heartbeat. Il messaggio nomina quello che è andato offline, o dice quanti ci sono andati, e se i passaggi dei runbook vengono ancora eseguiti su un altro Runner globale. Un Runner globale conta come offline quando non invia heartbeat da 5 minuti, mai per i minuti in cui OneUptime stesso era inattivo, e come tornato quando invia di nuovo un heartbeat, non prima di 6 minuti da quando è andato offline, così uno che continua a fermarsi e a ripartire viene segnalato una volta sola. Vedi [Quando un Runner globale smette di inviare heartbeat](/docs/runbooks/agents#quando-un-runner-globale-smette-di-inviare-heartbeat).

OneUptime li avvisa allo stesso modo anche quando una sonda globale smette di inviare dati mentre un'altra continua a farlo, e ancora una volta quando tutte inviano di nuovo dati. Il messaggio nomina la sonda, dice da quanto tempo non invia dati e quanti dei suoi monitor non vengono controllati da nessun'altra sonda. Una sonda globale conta come ferma quando non invia dati da 3 minuti, mai per i minuti in cui OneUptime stesso era inattivo, e ciascuna viene nominata una volta quando si ferma, poi una volta al giorno finché resta ferma. Una sonda che nessun monitor usa e che si è fermata più di 30 giorni fa non viene segnalata affatto. Integrità di OneUptime nel Pannello amministratore le nomina una per una, con l'ultima volta in cui hanno inviato dati, nel tuo fuso orario e nel tuo formato dell'ora. Vedi [Diagnosticare una sonda disconnessa](/docs/probe/custom-probe#diagnosticare-una-sonda-disconnessa).

Vengono segnalati anche gli SMS, le telefonate, le notifiche push, WhatsApp e Telegram del server quando smettono di partire, mai tramite quello che si è fermato. Un messaggio sugli SMS o sulle chiamate riporta il codice di errore di Twilio e cosa significa.

Vengono segnalate anche l'app Slack e l'app Microsoft Teams del server quando una delle due smette di funzionare per tutti i progetti, per esempio quando Slack rifiuta il client ID o il secret dell'app Slack, o quando il client secret dell'app Microsoft Teams è scaduto. Viene segnalata solo un'app che ha già funzionato: una non configurata, configurata solo in parte o che non ha mai funzionato resta una rilevazione in Integrità di OneUptime. Il messaggio dice cosa ha fermato l'app, mai un secret, e un altro dice quando torna a funzionare. Vedi [Quando Integrità di OneUptime dice che l'app Slack non funziona](/docs/self-hosted/slack-integration#quando-integrità-di-oneuptime-dice-che-lapp-slack-non-funziona) e [Quando Integrità di OneUptime dice che l'app Microsoft Teams non funziona](/docs/self-hosted/microsoft-teams-integration#quando-integrità-di-oneuptime-dice-che-lapp-microsoft-teams-non-funziona).

Viene segnalato anche un backup che non riesce, o nessun backup fatto in una settimana, come lo dice **Configurazione del server** nell'Admin Dashboard, e così qualsiasi altra cosa da correggere trovata da Integrità di OneUptime: quando l'hanno vista due controlli, una volta al giorno finché resta, e quando è risolta, con quanto è durata. Quando i backup pianificati della Edizione Enterprise si fermano, il messaggio dice perché, e se li ha disattivati un amministratore principale viene inviato una volta sola, non ogni giorno. Ciò che un'email sulla capacità ha già detto a ogni amministratore principale non viene inviato loro di nuovo via email.

Sotto le sue scelte, la scheda elenca tutto ciò che segnala, quando lo ha fatto l'ultima volta e dove andrà il suo prossimo messaggio. Dice quanti dispositivi raggiunge il push, e avvisa quando nessuno verrebbe a sapere che l'email si è fermata. **Invia prova** invia una prova tramite ogni modo scelto, e dice cosa ha fatto ciascuno.

Quando si ferma OneUptime stesso, o il suo PostgreSQL, non parte alcuna notifica di interruzione. Per saperlo, [fagli inviare un heartbeat](/docs/self-hosted/monitor-oneuptime#prima-di-iniziare) a un altro OneUptime o a OneUptime Cloud.

### Un riepilogo settimanale

Il lunedì mattina, tra le 08:00 e le 09:00 ora del server, ogni amministratore principale e l'**E-mail di notifica admin** ricevono un'email che riassume la settimana di Integrità di OneUptime:

- il punteggio di integrità di ogni giorno: la quota dei suoi controlli senza nulla da correggere;
- ciò che è ancora aperto, e ciò che si è aperto e risolto nella settimana, prima ciò che va corretto e poi ciò che dura da più tempo: cinque elementi, ciascuno con un link alla pagina in cui si corregge, e un link a Integrità di OneUptime per il resto;
- ciò che si esaurisce entro 30 giorni al ritmo attuale, come un disco di ClickHouse o la memoria di Valkey;
- una release più recente di OneUptime, quando ne esce una.

Viene inviata solo quando c'è qualcosa da dire: una settimana senza nulla di aperto, nulla che si sia aperto o risolto e nulla che si stia esaurendo non invia nulla. Per fermarla, disattiva **Riepilogo settimanale dell'integrità** nella scheda **Notifiche di interruzione**. Finché un amministratore principale non sceglie, è attiva su un server self-hosted e disattivata su OneUptime Cloud.

### Inviarle anche altrove

In **Destinazioni degli avvisi**, sotto la scheda **Notifiche di interruzione**, aggiungi fino a 10 posti a cui va anche ogni notifica di interruzione, così le persone che si occupano di OneUptime ne vengono a sapere dove lavorano già:

- **Webhook**: ogni evento viene inviato come JSON all'URL, firmato con un segreto condiviso. Vedi [Gli eventi di un webhook](#gli-eventi-di-un-webhook).
- **Slack** e **Microsoft Teams**: il webhook in entrata di un canale, o l'URL di un flusso di lavoro di Teams che pubblica in uno. Il messaggio dice ciò che dice l'email, con link a Integrità di OneUptime e alla guida.
- **PagerDuty**: la chiave di integrazione Events API v2 di un servizio, nella regione US o EU. Ogni cosa apre un incidente, risolto quando è finita.
- **Opsgenie**: la chiave dell'integrazione API di un team, nella regione US o EU. Ogni cosa apre un avviso, chiuso quando è finita.
- **Un altro OneUptime o OneUptime Cloud**: il suo URL e una chiave API del progetto in cui aprire gli avvisi.
- **Un progetto su questo server**.

Una destinazione viene avvisata di ciò che va risolto, e di quando è finito. L'avviso che un limite è vicino, come un disco pieno all'80%, va ai soli amministratori principali, via email.

Preferisci un altro OneUptime o OneUptime Cloud a un progetto su questo server. Quando questo server è inattivo, lo è anche un progetto su di esso, che chiama i suoi reperibili tramite l'email, gli SMS, le chiamate e il push di questo stesso server. Per questo a un progetto su questo server non viene mai inviato un messaggio su ciò che gli impedirebbe di chiamare: l'email, gli SMS, le chiamate, il push, WhatsApp, Telegram, l'app Microsoft Teams, i canali di notifica personalizzati, il lavoro in background, le connessioni a Valkey o a PostgreSQL di questo server.

Un progetto OneUptime riceve un avviso per ogni cosa, con la gravità di avviso più alta del progetto che non sia archiviata, etichettato `oneuptime-server`, così le regole di reperibilità degli avvisi del progetto possono chiamare chi indicano per quell'etichetta. Indica l'ID di una policy di reperibilità per chiamare anche quella policy. L'avviso viene risolto quando la cosa è finita. Se qualcuno lo risolve prima, il promemoria successivo, al più tardi un giorno dopo, ne apre uno nuovo. Alla chiave API di un progetto di un altro OneUptime servono le autorizzazioni **Membro del progetto** e **Create Label**, la seconda per creare l'etichetta.

Una destinazione che non accetta un messaggio non impedisce a nessun'altra di riceverlo. Quando una destinazione l'ha accettato, l'email degli amministratori principali non lo riceve. Una risoluzione che una destinazione non accetta viene inviata di nuovo 5 minuti dopo. **Invia prova** sulla riga di una destinazione le invia una prova, risolta subito dove apre un incidente o un avviso, e dice se è arrivata e, se no, che cosa ha risposto il destinatario. Dice anche quando un avviso si è dovuto aprire senza la sua etichetta o senza la sua policy di reperibilità, perché è archiviata o non esiste più. Un avviso del genere potrebbe non chiamare nessuno, quindi anche l'email degli amministratori principali riceve il messaggio.

Quando elimini o disattivi qualcosa che non funziona, come una sonda globale, anche quella cosa è finita: ogni destinazione risolve ciò che ha di aperto al riguardo e dice perché. A nessuno viene detto che funziona di nuovo.

#### Gli eventi di un webhook

Ogni evento è un `POST` di JSON:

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

- `event` è `opened`, `reminder` (una volta al giorno finché la cosa dura), `cleared` o `test`.
- `findingKey` indica la cosa: una rilevazione di Integrità di OneUptime, oppure `outage:` e ciò che si è fermato, come `outage:email`.
- `level` è `fix` o `warn`. `fix` dice cosa fare, ed è vuoto quando lo dice `words`.
- `adminUrl` apre la pagina in cui la cosa si corregge, oppure Integrità di OneUptime. `guideUrl` apre la sua guida, oppure è `null`.
- Anche l'intestazione `X-OneUptime-Event` nomina l'evento, come `server-alert.opened`.
- L'intestazione `X-OneUptime-Signature` è `sha256=` seguito dall'HMAC-SHA256 del corpo, in esadecimale, con il segreto condiviso come chiave. Verificala sul corpo così come è arrivato prima di agire sull'evento:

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

Rispondi con un 2xx quando hai ricevuto l'evento. A un destinatario che risponde 429 o un 5xx l'evento viene inviato di nuovo, al massimo due volte, dopo 1 secondo e poi 2, oppure dopo il suo `Retry-After` quando ne dà uno, fino a 5 secondi.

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

:::details "Questo ruolo fa accedere OneUptime senza l'ID esterno di questa configurazione" oppure "Questo ruolo si trova nell'account AWS proprio di questo OneUptime"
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
