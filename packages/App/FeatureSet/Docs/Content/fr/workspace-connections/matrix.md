# Matrix

Connectez OneUptime à tout serveur Matrix (Synapse, Dendrite, Conduit) ainsi qu'aux écosystèmes souverains Element, Tchap et BwMessenger. Publiez incidents, alertes, épisodes, maintenances planifiées, moniteurs, SLO et astreintes dans vos salons Matrix, créez automatiquement des salons d'incident privés, invitez les intervenants et agissez depuis Matrix par commandes bot ou réactions.

:::cards
- [Connecter Matrix](#connecter-matrix): Créez un compte bot sur votre serveur Matrix puis connectez le projet.
- [Connecter votre propre compte](#connecter-votre-propre-compte-matrix): Liez votre identifiant Matrix pour exécuter les commandes en votre nom.
- [Règles de notification](#règles-de-notification): Publiez dans des salons existants ou créez un salon dédié par incident.
- [Commandes bot et Appservice](#commandes-bot-et-appservice): Configurez Synapse ou Dendrite pour `!ack`, `!resolve`, `!note` et les réactions.
- [Réseau, AC interne et E2EE](#réseau-ac-interne-et-e2ee): Réseau auto-hébergé, autorité de certification interne et chiffrement des salons.
:::

## Fonctionnement

```mermaid title="D'un événement OneUptime à un salon Matrix"
flowchart TB
    event["Incident, alerte ou événement<br/>créé ou modifié"] --> rules{"Règles de notification<br/>correspondantes"}
    rules -->|"Créer un salon<br/>par événement"| own["Salon d'incident privé<br/>avec intervenants invités"]
    rules -->|"Publier dans des<br/>salons existants"| existing["Vos salons Matrix existants"]
    own --> message["Message formaté via<br/>API Client-Serveur v3"]
    existing --> message
    message -->|"L'intervenant envoie !ack,<br/>!resolve, !note ou réagit"| change["Appservice transmet l'action<br/>à OneUptime en son nom"]
```

Deux connexions assurent le fonctionnement :

- **La connexion du projet**, configurée une seule fois : un bot Matrix dédié (par exemple `@oneuptime-bot:matrix.internal.gov`) dont le jeton d'accès est chiffré au repos sur le serveur OneUptime. Il publie les messages, crée les salons d'incident et invite les intervenants via `/_matrix/client/v3`.
- **La connexion personnelle**: chaque intervenant relie son identifiant Matrix (`@alice:matrix.internal.gov`) via un lien de vérification à usage unique envoyé par message direct. Les commandes et réactions s'exécutent avec ses propres autorisations dans le projet.

## Avant de commencer

- **Rôle requis:** **Project Owner**, **Project Admin** ou **Project Member**. La déconnexion requiert **Project Owner** ou **Project Admin**.
- **Un serveur Matrix** (Synapse, Dendrite, Conduit, ou une instance Element, Tchap ou BwMessenger) permettant de créer un compte bot dédié et son jeton d'accès.
- **Salons d'incident non chiffrés** (recommandé pour les salons pilotés par bot) ou un proxy local tel que Pantalaimon si votre politique impose le chiffrement de bout en bout sur tous les salons.

OneUptime communique directement avec votre serveur Matrix sans relais cloud externe ni service tiers.

## Connecter Matrix

:::steps
### Créer un compte bot dédié sur votre serveur Matrix

Enregistrez un compte bot dédié (par exemple `@oneuptime-bot:matrix.internal.gov`) et générez un jeton d'accès longue durée. N'utilisez pas de compte personnel.

### Inviter le bot dans les salons existants

Invitez le bot dans chaque salon Matrix existant où OneUptime doit publier. Pour les salons créés automatiquement, le bot en est le créateur et y reste présent.

### Tester et connecter dans OneUptime

Ouvrez **Paramètres du projet** > **Espace de travail** > **Matrix**. Cliquez sur **Tester la connexion** pour vérifier votre URL de serveur (ex. `https://matrix.internal.gov`) et le jeton du bot via `/_matrix/client/v3/account/whoami` sans enregistrer. Cliquez ensuite sur **Connecter Matrix**, renseignez l'URL et le jeton, puis dépliez **Plus de champs** si besoin :

- **Visibilité par défaut des salons**: **Privé (sur invitation uniquement)** (par défaut) ou **Public** pour les salons d'incident créés automatiquement.
- **URL du client web**: votre URL web Element, Tchap ou BwMessenger (ex. `https://element.internal.gov`) afin que **Ouvrir dans Matrix** ouvre votre propre client plutôt que `matrix.to`.
- **Jeton HS Appservice**: le `hs_token` de votre enregistrement Appservice Matrix pour activer les commandes bot et réactions entrantes.

Tant qu'aucun espace de travail n'est connecté, la section **Espace de travail** des menus Incidents, Alertes, Maintenance planifiée, Moniteurs et Astreinte contient **Connecter un espace de travail**, qui mène aussi ici.

### Ajouter une règle de notification

Allez dans **Incidents** > **Espace de travail** > **Matrix** (ou Alertes, Moniteurs, Astreinte, Maintenances planifiées, Événements de sécurité ou SLO) et créez une règle. La section **Espace de travail** ne liste que les espaces de discussion que votre projet a connectés, donc **Matrix** y apparaît dès qu'il est connecté. Voir [Règles de notification](#règles-de-notification).
:::

Le jeton d'accès du bot et le `hs_token` Appservice sont chiffrés uniquement côté serveur OneUptime et ne sont jamais renvoyés au navigateur.

## Connecter votre propre compte Matrix

Pour exécuter les commandes bot (`!ack`, `!resolve`, `!note`) en votre nom et être invité automatiquement dans les salons d'incident, liez votre identifiant Matrix :

:::steps
### Demander un lien de vérification

Ouvrez **Paramètres utilisateur** > **Espace de travail** > **Matrix**, cliquez sur **Connectez votre compte Matrix** et saisissez votre identifiant Matrix complet (par exemple `@alice:matrix.internal.gov`).

### Ouvrir le lien depuis vos messages directs Matrix

OneUptime vous envoie un message direct contenant un lien de vérification. Ouvrez ce lien dans le même navigateur sous 15 minutes.
:::

Chaque lien est à usage unique, lié à la session navigateur qui l'a demandé et expire après 15 minutes. Personne ne peut associer le compte Matrix d'un tiers sans contrôler les deux comptes.

## Règles de notification

Les règles Matrix s'appliquent aux sept produits sous **Espace de travail** > **Matrix** : **Incidents** (y compris Épisodes et Résumés), **Alertes** (y compris Épisodes et Résumés), **Maintenances planifiées**, **Moniteurs**, **Astreinte**, **Événements de sécurité** et **SLO**. Voir [Règles de notification](/docs/workspace-connections/slack#règles-de-notification).

- **Salons existants**: indiquez les noms de salons, alias (`#ops:matrix.internal.gov`) ou identifiants canoniques (`!roomid:matrix.internal.gov`) séparés par des virgules.
- **Salons d'incident automatiques**: OneUptime crée un salon Matrix par incident, alerte, épisode ou événement de maintenance selon la visibilité par défaut, invite les intervenants liés et ajoute le bouton **Ouvrir dans Matrix** ainsi que la carte des membres **Salon Matrix**.
- **Messages formatés**: OneUptime publie chaque mise à jour en texte brut (`body`) et HTML assaini `org.matrix.custom.html` (`formatted_body`), tout en neutralisant `@room` dans les titres et descriptions cités.

## Commandes bot et Appservice

Pour permettre aux intervenants d'acquitter, résoudre ou commenter des incidents depuis Matrix, enregistrez OneUptime comme Application Service (Appservice) sur Synapse ou Dendrite.

### Commandes et réactions prises en charge

Dans tout salon Matrix créé par ou lié à un incident, une alerte ou un épisode :

| Action dans Matrix | Effet dans OneUptime |
| --- | --- |
| `!ack` / `!acknowledge` | Acquitte l'incident, l'alerte ou l'épisode lié au nom de l'expéditeur. |
| `!resolve` | Résout l'incident, l'alerte ou l'épisode lié au nom de l'expéditeur. |
| `!note <message>` | Ajoute une note interne privée à l'incident, l'alerte ou l'épisode lié. |
| `!help` | Publie la liste des commandes disponibles dans le salon. |
| 👀 / 👍 | Acquitte l'incident, l'alerte ou l'épisode lié. |
| ✅ | Résout l'incident, l'alerte ou l'épisode lié. |

### Enregistrement Appservice Synapse

Générez un `as_token` et un `hs_token` aléatoires, enregistrez le fichier sur votre serveur Synapse et reportez le même `hs_token` sous **Plus de champs** dans **Paramètres du projet** > **Espace de travail** > **Matrix** :

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

Référencez ce fichier dans `homeserver.yaml` sous `app_service_config_files`, puis rechargez Synapse :

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime vérifie le `hs_token` en temps constant sur chaque requête `PUT /_matrix/app/v1/transactions/:txnId`, déduplique les identifiants de transaction, ignore les événements émis par le bot pour éviter toute boucle et contrôle les autorisations du membre avant toute action.

## Réseau, AC interne et E2EE

- **Réseaux privés et déploiements air-gap**: OneUptime appelle directement votre serveur Matrix en HTTPS. Pour un serveur interne RFC 1918, définissez `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` ou ajoutez son hôte dans `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **PKI d'entreprise interne / AC personnalisée**: Si votre serveur Matrix utilise une autorité de certification interne, configurez `ssl.trustedCaBundle` dans Helm ou `NODE_EXTRA_CA_CERTS` dans Docker Compose. Voir [Installation air-gap](/docs/installation/air-gapped).
- **Chiffrement de bout en bout (E2EE)**: L'API Client-Serveur standard publie des événements `m.room.message` en clair. Désactivez le chiffrement sur les salons d'incident du bot, ou déployez [Pantalaimon](https://github.com/matrix-org/pantalaimon) comme proxy E2EE entre OneUptime et votre serveur Matrix.

## Dépannage

| Symptôme | Action recommandée |
| --- | --- |
| **Tester la connexion** échoue avec `401` / `M_UNKNOWN_TOKEN` | Régénérez le jeton d'accès du bot sur votre serveur Matrix puis reconnectez-le sous **Paramètres du projet** > **Espace de travail** > **Matrix**. |
| Les publications échouent avec `403` / `M_FORBIDDEN` | Invitez le bot dans le salon cible et vérifiez les niveaux de pouvoir afin qu'il puisse envoyer des messages et inviter des membres. |
| Erreur de certificat TLS sur un serveur interne | Ajoutez votre certificat AC interne dans `ssl.trustedCaBundle` (Helm) ou `NODE_EXTRA_CA_CERTS` (Docker Compose) puis redémarrez OneUptime. |
| Les commandes (`!ack`, `!resolve`, `!note`) ne répondent pas | Vérifiez que l'`url` et le `hs_token` Appservice correspondent, que Synapse joint OneUptime en HTTPS et que l'utilisateur a lié son identifiant Matrix dans **Paramètres utilisateur** > **Espace de travail** > **Matrix**. |
| Messages impossibles à déchiffrer | Les salons d'incident gérés directement par le bot doivent être non chiffrés ou passer par un proxy E2EE tel que Pantalaimon. |

## Étapes suivantes

:::cards
- [Slack](/docs/workspace-connections/slack): Guide complet des conditions et résumés des règles d'espace de travail.
- [Mattermost](/docs/workspace-connections/mattermost): Référence d'intégration de messagerie auto-hébergée.
- [Installation air-gap](/docs/installation/air-gapped): Exécuter OneUptime hors ligne avec une PKI interne et des registres privés.
:::
