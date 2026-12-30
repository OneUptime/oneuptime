# Fournisseurs SMS et appels

OneUptime prend en charge 13 fournisseurs natifs de SMS et d'appels vocaux, couvrant les plateformes CPaaS dans le cloud public, les hyperscalers et les infrastructures sur site en réseau isolé. Vous pouvez configurer un fournisseur différent pour les SMS et pour les appels vocaux, aussi bien au niveau global du serveur que par projet.

:::cards
- [Fournisseurs pris en charge](#fournisseurs-pris-en-charge): Comparer les canaux, le DTMF interactif, les politiques d'appels entrants et la compatibilité réseau isolé.
- [Routage combiné](#routage-combiné): Associer n'importe quel fournisseur de SMS à n'importe quel fournisseur vocal au niveau global ou par projet.
- [Configurer dans le tableau de bord](#configurer-dans-le-tableau-de-bord): Définir les valeurs par défaut du serveur ou les identifiants par projet.
- [Surcharges par variables d'environnement et Helm](#surcharges-par-variables-denvironnement-et-helm): Gérer le routage des fournisseurs en tant que code avec Docker Compose ou Helm.
- [SMS et appels en réseau isolé](/docs/self-hosted/air-gapped-sms-and-calls): Exécuter les alertes sans aucun accès à Internet via SMPP, SNPP, modems cellulaires ou SIP.
:::

## Routage combiné

La livraison des SMS et celle des appels vocaux sont résolues indépendamment pour chaque alerte, notification d'astreinte, vérification téléphonique et notification de page de statut. Par exemple, un déploiement peut envoyer des SMS via un SMSC SMPP interne ou Amazon SNS tout en passant des appels vocaux interactifs via Telnyx, AWS End User Messaging ou la passerelle hors ligne SIP Voice Gateway.

```mermaid title="Routage indépendant des fournisseurs SMS et voix"
flowchart TB
    Alert["Notification OneUptime"]
    SmsPath["Canal SMS"]
    CallPath["Canal d'appel vocal"]
    SmsProv["Fournisseur SMS<br/>Twilio, AWS, SMPP, SNPP"]
    CallProv["Fournisseur vocal<br/>Twilio, Telnyx<br/>Passerelle SIP"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

Ordre de résolution pour chaque canal :

1. Surcharge de projet configurée dans **Paramètres du projet > Notifications > Canaux de notification** correspondant au canal (**Appels et SMS**, **SMS uniquement** ou **Appels uniquement**).
2. Surcharge globale par variable d'environnement (`GLOBAL_SMS_PROVIDER` ou `GLOBAL_CALL_PROVIDER`).
3. Configuration globale du serveur enregistrée dans **Admin Dashboard > Paramètres > Appel et SMS**.

## Fournisseurs pris en charge

| Fournisseur | SMS | Appels vocaux | DTMF interactif | Appels entrants | Compatible réseau isolé |
| --- | --- | --- | --- | --- | --- |
| Twilio | Oui | Oui | Oui | Oui | Non |
| AWS End User Messaging | Oui | Oui | Non | Non | GovCloud / VPC |
| Amazon SNS | Oui | Non | Non | Non | GovCloud / VPC |
| Telnyx | Oui | Oui | Oui | Oui | Non |
| Vonage | Oui | Oui | Oui | Oui | Non |
| Plivo | Oui | Oui | Oui | Oui | Non |
| Azure Communication Services | Oui | Oui | Oui | Non | Azure Gov |
| Sinch | Oui | Oui | Oui | Non | Régional EU/US/AU/BR/CA |
| Modèle HTTP (SMSEagle / Teltonika / Personnalisé) | Oui | Oui | Personnalisé | Non | Oui |
| SMPP v3.4 natif | Oui | Non | Non | Non | Oui |
| SNPP natif (RFC 1861) | Oui | Non | Non | Non | Oui |
| SIP Voice Gateway | Non | Oui | Oui | Oui | Oui |
| Passerelle SMS et appels personnalisée | Oui | Oui | Via les URL d'action | Non | Oui |

## Configurer dans le tableau de bord

:::steps
### Ouvrir les paramètres globaux
Dans l'Admin Dashboard, ouvrez **Paramètres > Appel et SMS**.

### Choisir le fournisseur de SMS
Sélectionnez la carte **Fournisseur de SMS**, choisissez votre fournisseur, saisissez ses paramètres de connexion et ses identifiants, puis cliquez sur **Enregistrer**. Les champs secrets sont chiffrés au repos et ne sont jamais renvoyés dans les réponses API.

### Choisir le fournisseur d'appels vocaux
Sélectionnez la carte **Fournisseur d'appels**, choisissez le même fournisseur ou un autre fournisseur vocal, saisissez ses identifiants, puis cliquez sur **Enregistrer**.

### Tester la livraison
Utilisez **Envoyer un SMS de test** et **Passer un appel de test** sur la page pour confirmer la livraison de bout en bout avant de router des plannings d'astreinte en production.
:::

### Surcharges par projet

Les projets peuvent utiliser leurs propres identifiants de fournisseur SMS ou vocal sans affecter les autres projets du même serveur. Ouvrez **Paramètres du projet > Notifications > Canaux de notification**, ajoutez une configuration de fournisseur et définissez **Utiliser pour** sur **SMS uniquement**, **Appels uniquement** ou **Appels et SMS**. Un identifiant enregistré n'est jamais envoyé qu'à l'adresse pour laquelle il a été saisi : modifier l'adresse le redemande.

## Surcharges par variables d'environnement et Helm

Pour les déploiements GitOps, Terraform ou Kubernetes qui stockent les identifiants dans des Secrets plutôt que dans PostgreSQL, définissez `GLOBAL_SMS_PROVIDER` et `GLOBAL_CALL_PROVIDER` indépendamment. Tant que l'une de ces variables est définie, l'Admin Dashboard affiche le fournisseur qu'elle indique et ce qui ne va pas dans ses paramètres. Il ne s'y modifie pas : modifiez la variable et redémarrez OneUptime.

:::tabs
@tab Docker Compose
```bash title="config.env"
GLOBAL_SMS_PROVIDER=aws-sns
GLOBAL_SMS_PROVIDER_CONFIG_JSON='{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

GLOBAL_CALL_PROVIDER=telnyx
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"fromNumber":"+14155550100","connectionId":"123456789"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"apiKey":"KEY...","publicKey":"..."}'
```
@tab Kubernetes
```yaml title="values.yaml"
smsProvider:
  provider: "aws-sns"
  configJson: '{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

callProvider:
  provider: "telnyx"
  configJson: '{"fromNumber":"+14155550100","connectionId":"123456789"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

Valeurs valides pour `GLOBAL_SMS_PROVIDER` : `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs` et `sinch`.

Valeurs valides pour `GLOBAL_CALL_PROVIDER` : `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch` et `sip-voice-gateway`.

> [!NOTE]
> Dans le chart Helm, les valeurs intégrées `smsProvider.secretsJson` et `callProvider.secretsJson` sont stockées dans le Secret `<release>-integrations` et injectées via `secretKeyRef` plutôt que sous forme de simples variables d'environnement de pod. Pour les clusters de production, transmettez un Secret géré en externe via `existingSecret.name`.

### Authentification OAuth 2.0 et par échange de jetons pour les modèles HTTP

Pour les passerelles REST de SMS et de voix souveraines ou réglementées qui exigent des jetons de courte durée (comme `client_credentials` d'OAuth 2.0 avec **Keycloak**, ou les jetons de connexion de **Wazo `wazo-auth`**), configurez `tokenAuthMode` (`oauth2-client-credentials` ou `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath` et `tokenHeaderName` sous **Avancé** dans le fournisseur **Modèle HTTP**. Voir [SMS et appels en réseau isolé](/docs/self-hosted/air-gapped-sms-and-calls#authentification-par-oauth2-et-échange-de-jetons-modèle-http) pour des exemples JSON complets.

## Rappels de livraison

Les fournisseurs cloud et locaux renvoient de manière asynchrone le statut de livraison et les touches saisies sur le clavier vers OneUptime via des points de terminaison webhook signés :

| Fournisseur | Chemin de rappel SMS | Chemin de rappel vocal |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Configuré via Event Destination |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | Non applicable | `/notification/call/sip-status-callback/<id>/<token>` |

Pour **AWS End User Messaging / SNS** et **Azure Communication Services**, OneUptime génère automatiquement le secret de rapport de remise (`<token>`) quand vous enregistrez le fournisseur (vous pouvez aussi définir votre propre **Secret de rapport de remise** sous **Avancé**). Ouvrez les paramètres du fournisseur enregistré pour copier l'URL de rappel complète, ou passez `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) dans `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

L'Admin Dashboard lit ces rapports pour le fournisseur propre au serveur. Quand cinq SMS en moins d'une heure, vers trois numéros ou plus, n'ont pas été livrés alors que le fournisseur les avait acceptés, il indique que les SMS échouent, jusqu'à ce qu'un SMS du même numéro soit livré. Les appels qui n'ont pas pu être établis comptent de la même façon. Pour Twilio, le code d'erreur compte aussi : voir [Tester séparément la livraison et les callbacks](/docs/self-hosted/twilio-integration#4-tester-séparément-la-livraison-et-les-callbacks).

## Étapes suivantes

:::cards
- [SMS et appels en réseau isolé](/docs/self-hosted/air-gapped-sms-and-calls): Déployer des SMS, bipeurs et appels vocaux SIP locaux sans accès à Internet.
- [Intégration Twilio](/docs/self-hosted/twilio-integration): Configurer les comptes Twilio, les voix et les numéros de téléphone.
- [Passerelle SMS et appels](/docs/self-hosted/sms-and-call-gateway): Connecter une passerelle webhook JSON personnalisée.
- [Métriques de distribution des notifications](/docs/self-hosted/notification-delivery-metrics): Surveiller la latence et les taux de réussite par fournisseur.
:::
