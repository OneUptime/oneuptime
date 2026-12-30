# Fournisseurs d'e-mail

Envoyez les e-mails de OneUptime par l'API HTTPS d'un fournisseur d'e-mail plutôt que par un serveur SMTP : Amazon SES, SendGrid, Mailgun, Postmark ou Resend. Un projet en choisit un pour une configuration SMTP, et une installation auto-hébergée peut envoyer tous ses propres e-mails par l'un d'eux. L'API est jointe en HTTPS sur le port 443 : les e-mails partent donc même depuis les réseaux qui bloquent les ports SMTP, et la clé de chaque fournisseur est stockée chiffrée.

:::cards
- [Amazon SES](#amazon-ses): Une clé d'accès IAM, un rôle IAM de votre compte AWS ou le rôle IAM propre au serveur, et la région où votre expéditeur est vérifié.
- [SendGrid](#sendgrid): Une clé API avec l'accès Mail Send.
- [Mailgun](#mailgun): Une clé API, le domaine d'envoi et sa région.
- [Postmark](#postmark): Le jeton d'API du serveur.
- [Resend](#resend): Une clé API avec l'accès à l'envoi.
- [Variables d'environnement](#définir-le-mail-du-serveur-par-des-variables-denvironnement): Définir l'e-mail d'un serveur auto-hébergé depuis les values Helm ou `config.env`.
- [Dépannage](#dépannage): Ce que signifie le refus de chaque fournisseur.
:::

## Choisir un fournisseur

:::tabs
@tab Projet
Dans **Paramètres du projet > Notifications > Canaux de notification**, ouvrez **Plus de paramètres** et cliquez sur **Créer : Configuration SMTP** dans la carte **Configurations SMTP personnalisées**. À l'étape **Fournisseur**, saisissez un **Nom** et choisissez le fournisseur. L'étape suivante demande les paramètres de ce fournisseur, et l'étape **Expéditeur**, l'**E-mail de l'expéditeur** et le **Nom de l'expéditeur**. Une fois la configuration enregistrée, **Envoyer un e-mail de test** sur sa ligne vérifie qu'elle fonctionne.
@tab Instance auto-hébergée
Dans l'Admin Dashboard, ouvrez **Paramètres**, puis **Notifications > E-mails**. Dans la carte **Paramètres du serveur de messagerie**, cliquez sur **Modifier le serveur** et choisissez le fournisseur comme **Type de serveur de messagerie**. La carte du fournisseur apparaît en dessous, par exemple **Paramètres Amazon SES** : cliquez sur son bouton de modification, par exemple **Modifier Amazon SES**, et renseignez les paramètres du fournisseur et l'étape **Expéditeur**. Tant qu'il lui manque quelque chose, la carte indique ce qui manque, et chaque e-mail est refusé avec le paramètre à renseigner. Un serveur déployé depuis du code peut plutôt les définir par des variables d'environnement : voir [Définir l'e-mail du serveur par des variables d'environnement](#définir-le-mail-du-serveur-par-des-variables-denvironnement).
:::

| Fournisseur | Ce qu'il demande | Où OneUptime envoie |
| --- | --- | --- |
| Amazon SES | ID de clé d'accès, Clé d'accès secrète, Région | `https://email.<region>.amazonaws.com` (API SES v2) |
| SendGrid | Clé API | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | Clé API, Domaine, Région | `https://api.mailgun.net` ou `https://api.eu.mailgun.net` |
| Postmark | Jeton d'API du serveur | `https://api.postmarkapp.com/email` |
| Resend | Clé API | `https://api.resend.com/emails` |

Chaque e-mail part avec sa partie texte, et ses images (le logo de OneUptime, des captures d'écran) en pièces jointes intégrées. Quand un fournisseur limite votre cadence d'envoi, ou échoue de son côté, OneUptime réessaie après le délai que le fournisseur demande ; tout autre refus est conservé dans les journaux de notification, avec la réponse du fournisseur.

## Amazon SES

:::steps
### Vérifier l'expéditeur

Dans la [console Amazon SES](https://console.aws.amazon.com/ses/), dans la région depuis laquelle vous enverrez, vérifiez sous **Identities** l'adresse depuis laquelle vous envoyez, ou son domaine. Tant que votre compte est dans la sandbox SES, vérifiez aussi chaque destinataire, ou demandez un accès en production.

### Créer une clé d'accès

Créez pour OneUptime un utilisateur IAM avec une politique qui autorise `ses:SendEmail` sur votre identité, puis créez une clé d'accès pour cet utilisateur :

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

Une installation auto-hébergée sur AWS peut se passer de la clé et [se connecter avec le rôle IAM du serveur](#se-connecter-avec-le-rôle-iam-du-serveur) à la place, avec la même politique. La configuration d'un projet peut aussi s'en passer, et [se connecter avec un rôle IAM de votre compte AWS](#se-connecter-avec-un-rôle-iam-de-votre-compte-aws).

### Remplir l'étape Amazon SES

Laissez **Clé d'accès** comme **Type d'authentification**, et saisissez l'**ID de clé d'accès**, la **Clé d'accès secrète** et la **Région** dans laquelle votre identité est vérifiée, par exemple `us-east-1`.
:::

### Se connecter avec le rôle IAM du serveur

Une installation auto-hébergée peut envoyer ses propres e-mails en tant que rôle IAM, sans qu'aucune clé d'accès ne soit stockée dans OneUptime : sur AWS, le rôle qu'AWS donne au serveur ; partout ailleurs, un rôle auquel il se connecte avec IAM Roles Anywhere. Les identifiants expirent en quelques heures, et OneUptime en obtient de nouveaux avant qu'ils n'expirent. Cela ne concerne que les e-mails propres au serveur : le rôle du serveur est l'identité AWS propre au serveur, pas celle d'un projet. La configuration Amazon SES d'un projet se connecte avec une clé d'accès, ou avec [un rôle IAM de votre compte AWS](#se-connecter-avec-un-rôle-iam-de-votre-compte-aws).

Donnez au rôle la politique ci-dessus, puis exécutez OneUptime avec ce rôle :

:::tabs
@tab Amazon EKS
Avec les rôles IAM pour les comptes de service, créez le rôle avec une politique d'approbation pour le fournisseur OIDC de votre cluster, et faites créer par le chart Helm un compte de service portant l'ARN du rôle. Les pods app et worker de OneUptime s'exécutent sous ce compte :

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

Avec EKS Pod Identity, créez plutôt une association Pod Identity entre le rôle et ce compte de service, et omettez l'annotation.
@tab Amazon ECS
Définissez le rôle comme **Task role** de la définition de tâche de OneUptime.
@tab Amazon EC2
Attachez le rôle à l'instance comme profil d'instance. Avec OneUptime dans Docker sur l'instance, portez la limite de sauts des métadonnées d'instance à 2, pour que les conteneurs puissent les atteindre :

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
Hors d'AWS, sur vos propres serveurs ou dans un autre cloud, le serveur se connecte en tant que rôle via IAM Roles Anywhere, qui échange un certificat X.509 contre les identifiants du rôle. Dans IAM Roles Anywhere, créez un trust anchor pour votre autorité de certification et un profil pour le rôle. Placez ensuite l'outil d'identifiants d'AWS, `aws_signing_helper`, dans un dossier avec le certificat, sa clé privée et un fichier de configuration AWS dont le profil exécute l'outil comme son `credential_process` :

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

Avec Docker Compose, montez le dossier en lecture seule et indiquez le fichier et le profil dans `docker-compose.override.yml`, à côté de `docker-compose.yml` :

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

Avec le chart Helm, montez la configuration, le certificat et sa clé depuis un Secret avec `extraVolumes` et `extraVolumeMounts`, définissez `AWS_CONFIG_FILE` et `AWS_PROFILE` avec `extraEnv`, et placez l'outil dans une image construite sur celle de OneUptime : un Secret contient au plus 1 Mo. OneUptime exécute l'outil sans shell, par son chemin complet, pendant 30 secondes au plus, et uniquement depuis un fichier de configuration qu'il ne peut pas modifier : un fichier dans lequel il pourrait écrire est refusé.
:::

Ensuite, dans l'Admin Dashboard, cliquez sur **Modifier Amazon SES**, choisissez **Rôle IAM de ce serveur** comme **Type d'authentification** et saisissez la **Région**. L'enregistrement supprime toute clé d'accès stockée auparavant.

OneUptime cherche les identifiants du serveur là où les SDK AWS les cherchent, dans cet ordre : `AWS_ACCESS_KEY_ID` et `AWS_SECRET_ACCESS_KEY` dans son environnement, le profil AWS que nomme `AWS_PROFILE`, `AWS_CONFIG_FILE` ou `AWS_SHARED_CREDENTIALS_FILE` (ses clés, ou son `credential_process`), un jeton d'identité web (`AWS_ROLE_ARN` et `AWS_WEB_IDENTITY_TOKEN_FILE`), le point de terminaison des identifiants de conteneur d'Amazon ECS et d'EKS Pod Identity, puis le service de métadonnées d'instance d'EC2 (IMDSv2). Sans aucune des trois, OneUptime ne lit aucun fichier de configuration AWS.

### Se connecter avec un rôle IAM de votre compte AWS

La configuration Amazon SES d'un projet peut se connecter avec un rôle IAM de votre propre compte AWS : aucune clé n'est alors stockée dans OneUptime. OneUptime se connecte au rôle avec sa propre identité AWS et un ID externe que seuls les e-mails de votre projet utilisent, et chaque session dure une heure. Donnez au rôle la politique ci-dessus, et une politique d'approbation qui laisse entrer le compte AWS de OneUptime avec cet ID externe :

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

À l'étape **Amazon SES** de la configuration, choisissez **Rôle IAM de votre compte AWS** comme **Type d'authentification**. Sous l'**ARN du rôle**, **Configurer le rôle dans AWS** affiche l'**ID externe** de votre projet et cette politique d'approbation avec le compte de OneUptime et votre ID, prête à copier. Créez le rôle avec elle, saisissez son **ARN du rôle** et la **Région**, puis cliquez sur **Envoyer un e-mail de test** dans la ligne de la configuration. L'enregistrement du rôle supprime toute clé d'accès stockée auparavant.

OneUptime vérifie le rôle avant d'envoyer par lui, et ne se connecte jamais à :

- Un rôle dont la politique d'approbation n'exige pas l'ID externe de votre projet : tout projet qui connaît son ARN pourrait envoyer des e-mails par votre compte. Ajoutez la condition `sts:ExternalId` et envoyez un e-mail de test, qui vérifie à nouveau le rôle aussitôt. La vérification a lieu environ une fois par jour, et apparaît dans le CloudTrail du rôle comme un `AccessDenied` pour `sts:AssumeRole`.
- Un rôle du compte AWS propre à OneUptime, quoi qu'en dise sa politique d'approbation. Pour envoyer les e-mails propres au serveur par le compte où il s'exécute, utilisez plutôt [le rôle IAM du serveur](#se-connecter-avec-le-rôle-iam-du-serveur).

L'ID externe est propre à votre projet, et n'est pas un secret. Les rôles IAM de Cloud Connect en utilisent un autre : un rôle créé pour l'un n'est donc jamais utilisé par l'autre. Un serveur sans identité AWS propre, ni clé d'accès Cloud Connect ni identifiants AWS, ne peut se connecter à aucun rôle, et l'étape le dit.

## SendGrid

Dans SendGrid, ouvrez **Settings > API Keys**, créez une clé avec l'accès **Mail Send**, et vérifiez l'adresse depuis laquelle vous envoyez (Single Sender Verification) ou son domaine (Domain Authentication). Saisissez la clé comme **Clé API** à l'étape **SendGrid**.

## Mailgun

Dans Mailgun, ajoutez et vérifiez votre domaine d'envoi, par exemple `mg.example.com`, puis créez une clé d'envoi pour ce domaine, ou utilisez la clé API de votre compte. À l'étape **Mailgun**, saisissez la **Clé API** et le **Domaine**, et choisissez la **Région** dans laquelle le domaine a été créé : `EU` pour un domaine de la région UE de Mailgun, `US` pour les autres. L'**E-mail de l'expéditeur** doit être une adresse de ce domaine. Un domaine sandbox n'envoie qu'à ses destinataires autorisés.

## Postmark

Dans Postmark, ouvrez le serveur qui envoie, puis son onglet **API Tokens**, et copiez le jeton d'API du serveur : un jeton de compte n'envoie pas. Saisissez-le comme **Jeton d'API du serveur** à l'étape **Postmark**. L'**E-mail de l'expéditeur** doit être une signature d'expéditeur confirmée, ou une adresse d'un domaine vérifié. Tant que Postmark n'a pas approuvé votre compte, il n'envoie qu'aux adresses de votre propre domaine.

## Resend

Dans Resend, ajoutez et vérifiez votre domaine sous **Domains**, puis créez sous **API Keys** une clé API avec l'accès à l'envoi. Saisissez-la comme **Clé API** à l'étape **Resend**, avec un **E-mail de l'expéditeur** de votre domaine vérifié. Le domaine de test de Resend n'envoie qu'à votre propre adresse.

## Définir l'e-mail du serveur par des variables d'environnement

Un serveur auto-hébergé déployé depuis du code peut démarrer en envoyant déjà ses e-mails, sans rien configurer à la main : définissez ses paramètres d'e-mail par des variables d'environnement, depuis Terraform ou ce qui déploie OneUptime. Dès que `GLOBAL_EMAIL_SERVER_TYPE` est définie, le serveur envoie ses propres e-mails comme le décrivent les variables. Les paramètres enregistrés dans l'Admin Dashboard sous **Paramètres**, puis **Notifications > E-mails**, ne sont pas utilisés, et cette page affiche ceux-ci en lecture seule, chaque champ avec la variable qui le définit. Laissez `GLOBAL_EMAIL_SERVER_TYPE` vide pour configurer plutôt l'e-mail dans l'Admin Dashboard. Les configurations SMTP des projets ne changent pas.

| Variable | Valeur Helm | Ce qu'elle contient |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` ou `resend`. C'est elle qui fait lire les autres variables à OneUptime |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | L'adresse d'où part chaque e-mail |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | Le nom sous lequel part chaque e-mail. Obligatoire pour `custom-smtp` et `sendgrid` |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (aussi quand elle est vide), ou `microsoft-graph` pour envoyer par Microsoft Graph avec l'application OAuth |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | Le serveur de messagerie, par exemple `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | Son port, par exemple `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` pour n'envoyer que par une connexion chiffrée avec un certificat valide, ou `false` (aussi quand elle est vide) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (aussi quand elle est vide), `oauth` ou `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | La boîte aux lettres sous laquelle se connecter, aussi pour `oauth`. Laissez-la vide avec le mot de passe pour envoyer sans se connecter |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`, ou un Secret nommé dans `email.existingSecret.name` | Son mot de passe |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (aussi quand elle est vide) ou `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | L'ID client de l'application OAuth |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`, ou un Secret nommé dans `email.existingSecret.name` | Son secret client ; pour `jwt-bearer`, sa clé privée au format PEM |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | Son URL de jeton |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | Son scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`, ou un Secret nommé dans `email.existingSecret.name` | La clé API de SendGrid |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (aussi quand elle est vide), ou `server-iam-role` pour se connecter avec le rôle IAM du serveur |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | L'ID de la clé d'accès |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`, ou un Secret nommé dans `email.existingSecret.name` | Sa clé d'accès secrète |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | La région où votre expéditeur est vérifié, par exemple `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`, ou un Secret nommé dans `email.existingSecret.name` | La clé API de Mailgun |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | Le domaine d'envoi, par exemple `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (aussi quand elle est vide) ou `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`, ou un Secret nommé dans `email.existingSecret.name` | Le jeton d'API du serveur Postmark |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`, ou un Secret nommé dans `email.existingSecret.name` | La clé API de Resend |

Seules les variables que lit le type de serveur sont utilisées : les `GLOBAL_EMAIL_SMTP_` pour `custom-smtp`, et celles d'un fournisseur pour ce fournisseur. Le journal du serveur et l'Admin Dashboard nomment toute autre variable définie, comme inutilisée.

Avec Helm, définissez-les sous `email` dans vos values. Pour que le mot de passe ou la clé ne figure pas dans les values que Helm enregistre à chaque release, placez-le dans un Secret à vous et nommez ce Secret dans `email.existingSecret.name`. Le chart le lit sous la clé nommée dans `email.existingSecret.key`, sinon sous la clé qui porte son nom : `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` ou `resendApiKey`.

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

Le chart refuse d'autres valeurs `email` sans `email.serverType`, des paramètres sans le mot de passe ou la clé qu'ils lisent, un mot de passe ou une clé donné à la fois dans les values et dans un Secret, et un Secret dont les paramètres ne lisent rien. Avec Terraform, définissez les mêmes valeurs sur un `helm_release`, le mot de passe ou la clé comme valeur sensible.

Avec Docker Compose, définissez les paramètres `GLOBAL_EMAIL_` dans `config.env`, puis lancez `npm run start` pour recréer les conteneurs.

OneUptime lit les variables au démarrage. Si l'une d'elles est erronée, par exemple un port qui n'est pas un nombre ou un mot de passe manquant, le serveur n'envoie aucun e-mail tant que ce n'est pas corrigé ; le journal du serveur, les paramètres d'e-mail de l'Admin Dashboard et la liste de contrôle de `/admin/setup` nomment la variable. Les mots de passe et les clés ne sont jamais affichés. Pour changer les paramètres, modifiez les variables et redémarrez OneUptime : l'Admin Dashboard ne les modifie pas.

## Voir ce que le serveur a envoyé

Sur un serveur auto-hébergé, **Paramètres > Notifications > E-mails** dans l'Admin Dashboard se termine par la carte **Journal des e-mails**. Elle liste chaque e-mail que le serveur a envoyé par ses propres paramètres et qui n'appartient à aucun projet, comme une réinitialisation de mot de passe, un lien de connexion ou une invitation, et chaque e-mail qu'il n'a pas pu envoyer, ceux d'un projet aussi : à qui il est parti, quand, ce que c'était et ce que le service de messagerie a répondu.

- Activez **Uniquement les e-mails en échec** pour ne voir que les e-mails qui ne sont pas partis.
- L'e-mail d'un projet qui est parti se trouve dans les journaux de ce projet, pas ici. Un e-mail envoyé par le serveur de messagerie propre d'un projet n'y est jamais.
- Le journal ne garde jamais le message lui-même, car une réinitialisation de mot de passe ou un lien de connexion laisse entrer quiconque le détient. Un lien dans un objet est gardé sous la forme `[link]`.
- Seuls les administrateurs principaux peuvent le lire. Chaque e-mail est conservé 30 jours.

## Lire les rebonds et les plaintes pour spam

Qu'un service de messagerie prenne un e-mail ne veut pas dire que l'e-mail arrive : une boîte aux lettres supprimée après le départ de son propriétaire le fait rebondir plus tard, et un abonné qui ne veut plus des e-mails de la page de statut en signale un comme spam. Faites pointer le service de messagerie du serveur vers OneUptime, et il lit les deux :

- La ligne de l'e-mail dans le **Journal des e-mails** de son projet passe de **Succès** à **Livrés**, à **Rebondi**, avec ce qu'a répondu le serveur de messagerie du destinataire, ou à **Marqué comme spam**.
- Une adresse qui a rebondi rejoint **Adresses refusées par le serveur de messagerie** dans **Paramètres > Notifications > E-mails**, et en sort dès qu'un e-mail qui lui est adressé est livré.
- **Santé OneUptime > Livraison** compte chaque rebond comme un e-mail non livré, avec son code de réponse SMTP.
- Quand l'e-mail d'une alerte d'astreinte rebondit, l'alerte est marquée comme non livrée : la politique d'astreinte peut alors alerter tout de suite son niveau suivant, et une adresse dont les dernières alertes ont rebondi ne compte plus comme un moyen de joindre la personne. Voir [Comment les niveaux alertent les personnes](/docs/on-call/escalation-rules#comment-les-niveaux-alertent-les-personnes).
- La carte **Rebonds et plaintes pour spam** de **Paramètres > Notifications > E-mails** montre les taux de rebond et de plaintes des dernières 24 heures. Santé OneUptime avertit quand le taux de plaintes dépasse 0,1 % ou que le taux de rebond atteint 5 % (au moins cinq rebonds), les taux à partir desquels Amazon SES examine un compte, et demande de corriger à 0,5 % et 10 %, où SES peut suspendre le compte et où chaque e-mail échoue.

Seul le service de messagerie propre au serveur est lu. Un e-mail envoyé par le serveur de messagerie propre d'un projet, par Microsoft Graph, ou avant cette configuration, garde **Succès**. Un e-mail que le service de messagerie n'a pas envoyé, ou qu'il a cessé d'essayer de livrer (une boîte aux lettres pleine, une adresse sur sa liste de suppression), passe à **Erreur**, avec la raison du service. Il compte comme non livré et non comme un rebond, et son alerte d'astreinte est marquée elle aussi comme non livrée. Tant que le service de messagerie essaie encore, rien ne change.

Pour le configurer, copiez l'adresse du service de messagerie depuis **URL des événements** sur la carte, par exemple `https://oneuptime.example.com/api/notification/email/events/sendgrid`, puis :

| Service de messagerie | Dans le service de messagerie | À enregistrer sous **Modifier les événements e-mail** |
| --- | --- | --- |
| Amazon SES | Créez un topic SNS, et envoyez-y les notifications de rebond, de plainte et de livraison de l'identité ou du jeu de configuration. Dans un jeu de configuration, choisissez aussi **Rejects**. Enregistrez d'abord son ARN ici, puis abonnez l'adresse au topic en HTTPS : OneUptime confirme l'abonnement. | L'ARN du topic, dans **ARN des topics Amazon SNS**. |
| SendGrid | **Settings > Mail Settings > Event Webhook** : l'adresse comme Post URL, avec Delivered, Bounced, Dropped et Spam Reports, et **Signed Event Webhook Requests** activé. | La **Verification Key** qu'affiche SendGrid. |
| Mailgun | **Sending > Webhooks** : l'adresse pour Delivered Messages, Permanent Failure et Spam Complaints. | La **HTTP webhook signing key**. |
| Postmark | Les **Webhooks** du serveur : l'adresse avec un nom d'utilisateur et un mot de passe de votre choix, comme `https://name:password@oneuptime.example.com/...`, pour Delivery, Bounce et Spam Complaint. | Les mêmes nom d'utilisateur et mot de passe. |
| Resend | **Webhooks** : l'adresse, pour `email.delivered`, `email.bounced`, `email.suppressed`, `email.failed` et `email.complained`. | Le **Signing Secret** du webhook, qui commence par `whsec_`. |

Un événement qui n'est pas signé avec ce que vous avez enregistré est refusé, de même que chaque événement d'un service de messagerie pour lequel rien n'est enregistré : le journal du serveur dit pourquoi, une fois par minute. La clé de signature de Mailgun, le secret de signature de Resend et le mot de passe Postmark sont stockés chiffrés. La clé de vérification de SendGrid est une clé publique, et l'ARN d'un topic n'est pas un secret.

## Être prévenu quand l'e-mail ou les sondes s'arrêtent

Quand l'e-mail du serveur cesse de fonctionner, qu'aucune sonde globale ne rend plus compte, qu'une sonde globale prend du retard (ses moniteurs sont vérifiés, ou ses équipements réseau interrogés, moins souvent que prévu), ou que les réplicas App cessent de confier leur travail aux sondes (ils refusent la plupart de leurs demandes de travail pendant plusieurs minutes), OneUptime prévient les administrateurs principaux, puis encore une fois quand tout est rétabli. Un serveur dont toutes les sondes sont personnalisées est prévenu aussi pour les réplicas App. Choisissez où dans la carte **Notifications de panne**, sous **Santé OneUptime** dans l'Admin Dashboard :

- **Push sur les appareils des administrateurs principaux** envoie une notification push à chaque appareil sur lequel un administrateur principal s'est connecté à l'app OneUptime. Elle est activée jusqu'à ce que vous la désactiviez.
- **Envoyer un SMS à ce numéro** envoie un SMS par les paramètres SMS du serveur.
- L'**E-mail de notification admin** est prévenu de tout, sauf de l'e-mail lui-même.
- Quand aucun de ces moyens ne prend un message, par exemple sur un nouveau serveur dont le push n'atteint encore aucun appareil, l'adresse e-mail de chaque administrateur principal le reçoit, sauf s'il concerne l'e-mail.

Un message ne passe jamais par le canal qui s'est arrêté : un message sur l'e-mail ne part donc jamais par e-mail, ni par un canal par lequel le serveur ne peut pas envoyer en ce moment. Qu'une chose fonctionne de nouveau est signalé à la prochaine vérification de OneUptime, dans les 5 minutes. Tout autre changement attend qu'une heure se soit écoulée depuis le dernier message sur la même chose, et ce qui reste en panne est signalé une fois par jour, avec depuis combien de temps. Les membres d'un projet ne sont prévenus que si leur projet est ajouté sous **Destinations d'alerte**, plus bas.

Un message sur les réplicas App les nomme, dit depuis combien de temps ils refusent leur travail aux sondes, et à combien de sondes. Il n'est signalé qu'ils distribuent de nouveau le travail qu'une fois qu'aucun n'a refusé pendant une demi-heure, si bien qu'un réplica qui s'arrête et repart sans cesse n'est signalé qu'une fois. Santé OneUptime les liste dans le tableau de bord admin sous **Distribution du travail aux sondes**, avec le moment où cela a commencé, dans votre fuseau horaire et au format horaire de votre choix.

Un [canal de notification personnalisé](/docs/self-hosted/custom-notification-channels#quand-un-canal-cesse-de-livrer) activé qui cesse de livrer les alertes est signalé aussi, **E-mail de notification admin** compris, puis encore une fois quand les canaux livrent de nouveau. Le message nomme le canal et la raison, comme HTTP 503, jamais son URL.

OneUptime les prévient aussi, de la même façon, quand un agent Runbook global cesse d'envoyer des heartbeats. Le message nomme celui qui est passé hors ligne, ou dit combien l'ont fait, et si les étapes de runbook s'exécutent encore sur un autre agent Runbook global. Un agent Runbook global compte comme hors ligne dès qu'il n'a pas envoyé de heartbeat depuis 5 minutes, jamais pour les minutes pendant lesquelles OneUptime lui-même était arrêté, et comme de retour dès qu'il envoie de nouveau des heartbeats, au plus tôt 6 minutes après être passé hors ligne : un agent qui s'arrête et repart sans cesse n'est donc signalé qu'une fois. Voir [Quand un agent Runbook global cesse d'envoyer des heartbeats](/docs/runbooks/agents#quand-un-agent-runbook-global-cesse-denvoyer-des-heartbeats).

OneUptime les prévient aussi, de la même façon, quand une sonde globale cesse de se signaler alors qu'une autre se signale encore, puis une fois de plus quand toutes se signalent de nouveau. Le message nomme la sonde, dit depuis combien de temps elle ne s'est pas signalée, et combien de ses moniteurs ne sont vérifiés par aucune autre sonde. Une sonde globale compte comme arrêtée dès qu'elle ne s'est pas signalée depuis 3 minutes, jamais pour les minutes où OneUptime lui-même était arrêté, et chacune est nommée une fois quand elle s'arrête, puis une fois par jour tant qu'elle reste arrêtée. Une sonde qu'aucun moniteur n'utilise et qui s'est arrêtée il y a plus de 30 jours n'est pas signalée du tout. Santé OneUptime, dans l'Admin Dashboard, nomme chacune, avec le moment où elle s'est signalée pour la dernière fois, dans votre fuseau horaire et selon votre horloge. Voir [Diagnostiquer une sonde déconnectée](/docs/probe/custom-probe#diagnostiquer-une-sonde-déconnectée).

Les SMS, appels téléphoniques, notifications push, WhatsApp et Telegram du serveur sont signalés aussi quand ils cessent de partir, jamais par celui qui s'est arrêté. Un message sur les SMS ou les appels donne le code d'erreur de Twilio et ce qu'il signifie.

L'application Slack et l'application Microsoft Teams du serveur sont signalées aussi quand l'une d'elles cesse de fonctionner pour tous les projets, par exemple quand Slack refuse l'ID client ou le secret de l'application Slack, ou quand le secret client de l'application Microsoft Teams a expiré. Seule une application qui a déjà fonctionné est signalée : une application non configurée, configurée en partie seulement ou qui n'a jamais fonctionné reste un constat dans Santé OneUptime. Le message dit ce qui a arrêté l'application, jamais un secret, et un autre dit quand elle fonctionne de nouveau. Voir [Quand Santé OneUptime indique que l'application Slack ne fonctionne pas](/docs/self-hosted/slack-integration#quand-santé-oneuptime-indique-que-lapplication-slack-ne-fonctionne-pas) et [Quand Santé OneUptime indique que l'application Microsoft Teams ne fonctionne pas](/docs/self-hosted/microsoft-teams-integration#quand-santé-oneuptime-indique-que-lapplication-microsoft-teams-ne-fonctionne-pas).

Une sauvegarde qui échoue, ou aucune sauvegarde depuis une semaine, est signalée aussi, comme l'indique **Configuration du serveur** dans l'Admin Dashboard, tout comme tout autre point à corriger que trouve Santé OneUptime : une fois que deux vérifications l'ont vu, une fois par jour tant qu'il reste, et une fois qu'il est corrigé, avec sa durée. Quand les sauvegardes planifiées de l'Édition Enterprise s'arrêtent, le message dit pourquoi, et quand un administrateur principal les a désactivées, il n'est envoyé qu'une fois, pas chaque jour. Ce qu'un e-mail de capacité a déjà dit à tous les administrateurs principaux ne leur est pas envoyé de nouveau par e-mail.

Sous ses choix, la carte liste tout ce qu'elle signale, quand elle l'a fait pour la dernière fois, et où part son prochain message. Elle indique combien d'appareils le push atteint, et avertit quand personne ne serait prévenu de l'arrêt de l'e-mail. **Envoyer le test** envoie un test par chacun des moyens choisis, et indique ce que chacun a donné.

Quand OneUptime lui-même s'arrête, ou son PostgreSQL, aucune notification de panne ne part. Pour l'apprendre, [faites-lui envoyer un heartbeat](/docs/self-hosted/monitor-oneuptime#avant-de-commencer) à un autre OneUptime ou à OneUptime Cloud.

### Un résumé hebdomadaire

Le lundi matin, entre 08:00 et 09:00 heure du serveur, chaque administrateur principal et l'**E-mail de notification admin** reçoivent un e-mail qui résume la semaine de Santé OneUptime :

- le score de santé de chaque jour : la part de ses vérifications sans rien à corriger ;
- ce qui est encore ouvert, et ce qui s'est ouvert et résolu dans la semaine, ce qui est d'abord à corriger puis ce qui dure le plus : cinq points, chacun avec un lien vers la page où il se corrige, et un lien vers Santé OneUptime pour le reste ;
- ce qui s'épuise d'ici 30 jours à son rythme, comme un disque ClickHouse ou la mémoire de Valkey ;
- une version plus récente de OneUptime, quand il y en a une.

Il n'est envoyé que lorsqu'il y a quelque chose à dire : une semaine sans rien d'ouvert, rien qui se soit ouvert ou résolu et rien qui s'épuise n'envoie rien. Pour l'arrêter, désactivez **Résumé hebdomadaire de santé** sur la carte **Notifications de panne**. Tant qu'un administrateur principal n'a pas choisi, il est activé sur un serveur auto-hébergé et désactivé sur OneUptime Cloud.

### Les envoyer aussi ailleurs

Sous **Destinations d'alerte**, sous la carte **Notifications de panne**, ajoutez jusqu'à 10 endroits où va aussi chaque notification de panne, pour que les personnes qui s'occupent de OneUptime l'apprennent là où elles travaillent déjà :

- **Webhook** : chaque événement est envoyé en JSON à l'URL, signé avec un secret partagé. Voir [Les événements d'un webhook](#les-événements-dun-webhook).
- **Slack** et **Microsoft Teams** : le webhook entrant d'un canal, ou l'URL d'un flux de travail Teams qui publie dans un canal. Le message dit ce que dit l'e-mail, avec des liens vers Santé OneUptime et vers le guide.
- **PagerDuty** : la clé d'intégration Events API v2 d'un service, dans la région US ou EU. Chaque problème ouvre un incident, résolu quand il prend fin.
- **Opsgenie** : la clé de l'intégration API d'une équipe, dans la région US ou EU. Chaque problème ouvre une alerte, fermée quand il prend fin.
- **Un autre OneUptime ou OneUptime Cloud** : son URL et une clé API du projet dans lequel ouvrir les alertes.
- **Un projet de ce serveur**.

Une destination apprend ce qui est à corriger, et quand c'est terminé. L'avertissement qu'une limite est proche, comme un disque plein à 80 %, va aux seuls administrateurs principaux, par e-mail.

Préférez un autre OneUptime ou OneUptime Cloud à un projet de ce serveur. Quand ce serveur est en panne, un projet qu'il héberge l'est aussi, et ce projet alerte son astreinte par l'e-mail, les SMS, les appels et le push de ce même serveur. Un projet de ce serveur ne reçoit donc jamais de message sur ce qui l'empêcherait d'alerter : l'e-mail, les SMS, les appels, le push, WhatsApp, Telegram, l'application Microsoft Teams, les canaux de notification personnalisés, le travail en arrière-plan, Valkey ou les connexions PostgreSQL de ce serveur.

Un projet OneUptime reçoit une alerte pour chaque problème, à la gravité d'alerte la plus élevée du projet qui n'est pas archivée, avec l'étiquette `oneuptime-server`, pour que les règles d'astreinte des alertes du projet puissent alerter les personnes qu'elles désignent pour cette étiquette. Donnez l'ID d'une politique d'astreinte pour alerter aussi cette politique. L'alerte est résolue quand le problème prend fin. Si quelqu'un la résout avant, le rappel suivant, au plus tard un jour après, en ouvre une nouvelle. La clé API d'un projet d'un autre OneUptime a besoin des autorisations **Membre du projet** et **Create Label**, la seconde pour créer l'étiquette.

Une destination qui ne prend pas un message n'empêche aucune autre de le recevoir. Quand une destination l'a pris, l'e-mail propre des administrateurs principaux ne le reçoit pas. Une résolution qu'une destination ne prend pas lui est renvoyée 5 minutes plus tard. **Envoyer le test**, sur la ligne d'une destination, lui envoie un test, résolu aussitôt là où il ouvre un incident ou une alerte, et indique s'il est arrivé et, sinon, ce que le destinataire a répondu. Il indique aussi quand une alerte a dû être ouverte sans son étiquette ou sans sa politique d'astreinte, parce que celle-ci est archivée ou n'existe plus. Une telle alerte n'alerte peut-être personne : l'e-mail propre des administrateurs principaux reçoit donc aussi le message.

Quand vous supprimez ou désactivez ce qui est en panne, par exemple une sonde globale, le problème prend fin aussi : chaque destination résout ce qu'elle a d'ouvert à ce sujet et dit pourquoi. Personne n'est informé que cela fonctionne de nouveau.

#### Les événements d'un webhook

Chaque événement est un `POST` de JSON :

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

- `event` vaut `opened`, `reminder` (une fois par jour tant que le problème dure), `cleared` ou `test`.
- `findingKey` nomme le problème : un constat de Santé OneUptime, ou `outage:` suivi de ce qui s'est arrêté, comme `outage:email`.
- `level` vaut `fix` ou `warn`. `fix` dit quoi faire, et est vide quand `words` le dit.
- `adminUrl` ouvre la page où le problème se corrige, ou Santé OneUptime. `guideUrl` ouvre son guide, ou vaut `null`.
- L'en-tête `X-OneUptime-Event` nomme aussi l'événement, comme `server-alert.opened`.
- L'en-tête `X-OneUptime-Signature` vaut `sha256=` suivi du HMAC-SHA256 du corps, en hexadécimal, calculé avec le secret partagé. Vérifiez-le sur le corps tel qu'il est arrivé avant d'agir sur l'événement :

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

Répondez par un 2xx une fois l'événement reçu. Un destinataire qui répond 429 ou un 5xx le reçoit de nouveau, deux fois au plus, après 1 seconde puis 2, ou après son `Retry-After` quand il en donne un, jusqu'à 5 secondes.

## Dépannage

Un e-mail de test qui ne part pas indique pourquoi. Pour tout autre e-mail, ouvrez l'onglet **E-mail** de **Paramètres du projet > Notifications > Journaux de notification** et sélectionnez **Voir le message de statut** sur sa ligne.

:::details "Amazon SES needs a verified identity in …"
L'**E-mail de l'expéditeur**, ou son domaine, n'est pas vérifié dans la région définie dans la configuration, ou le compte est dans la sandbox SES et le destinataire n'est pas vérifié. Vérifiez-le dans cette région, ou demandez un accès en production.
:::

:::details "Amazon SES does not recognize the access key" ou "did not accept the request's signature"
Vérifiez l'**ID de clé d'accès**, que la clé est active dans IAM, et que la **Clé d'accès secrète** est bien celle créée avec elle. Une signature est aussi refusée quand l'horloge du serveur n'est pas à l'heure.
:::

:::details "The access key may not send with Amazon SES"
La politique de l'utilisateur IAM n'autorise pas `ses:SendEmail` sur votre identité. Ajoutez la politique ci-dessus.
:::

:::details "This server has no AWS credentials"
Le serveur se connecte avec son rôle IAM, mais AWS ne lui donne aucun identifiant. Exécutez-le avec le rôle, comme le montre [Se connecter avec le rôle IAM du serveur](#se-connecter-avec-le-rôle-iam-du-serveur), puis redémarrez les pods ou les tâches de OneUptime : un pod reçoit les paramètres de son rôle à son démarrage. Dans Docker sur Amazon EC2, le message indique aussi quand la limite de sauts des métadonnées d'instance est trop basse.
:::

:::details "This server's IAM role may not send with Amazon SES" ou "did not let this server assume the role"
La politique du rôle n'autorise pas `ses:SendEmail` sur votre identité : ajoutez la politique ci-dessus. Ou, sur Amazon EKS, la politique d'approbation du rôle n'autorise pas `sts:AssumeRoleWithWebIdentity` pour le fournisseur OIDC de votre cluster et le compte de service de OneUptime.
:::

:::details "This role lets OneUptime sign in without this config's external ID" ou "This role is in this OneUptime's own AWS account"
OneUptime n'envoie pas par le rôle, comme l'explique [Se connecter avec un rôle IAM de votre compte AWS](#se-connecter-avec-un-rôle-iam-de-votre-compte-aws). Ajoutez à la politique d'approbation du rôle la condition `sts:ExternalId` qu'affiche **Configurer le rôle dans AWS** dans la configuration, ou créez le rôle dans votre propre compte AWS, puis envoyez un e-mail de test.
:::

:::details "Mailgun has no domain … in its US region"
Le domaine n'est pas dans la région vers laquelle la configuration envoie. Vérifiez le **Domaine**, et réglez la **Région** sur `EU` si le domaine y a été créé.
:::

:::details "is not a confirmed sender signature in Postmark" ou "is not a verified domain in Resend"
Confirmez l'**E-mail de l'expéditeur** comme expéditeur, ou vérifiez son domaine, dans le tableau de bord du fournisseur.
:::

:::details "did not accept the API key" ou "did not accept the server API token"
Vérifiez la clé de la configuration : celle de SendGrid a besoin de l'accès Mail Send, la clé d'envoi de Mailgun ne fonctionne que pour son propre domaine, Postmark a besoin du jeton du serveur, et celle de Resend a besoin de l'accès à l'envoi.
:::

## Étapes suivantes

:::cards
- [SMTP](/docs/emails/smtp): Envoyer plutôt par votre propre serveur de messagerie ou par Microsoft 365.
- [Abonnés et annonces](/docs/status-pages/subscribers): Envoyer les e-mails aux abonnés d'une page de statut par une configuration SMTP du projet.
:::
