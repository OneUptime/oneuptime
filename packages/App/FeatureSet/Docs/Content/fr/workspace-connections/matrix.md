# Matrix

Connectez OneUptime à tout serveur Matrix (Synapse, Dendrite, Conduit) ainsi qu'aux écosystèmes Matrix souverains comme Element, Tchap et BwMessenger. Publiez incidents, alertes, épisodes, maintenances planifiées, moniteurs, SLO et mises à jour d'astreinte dans des salons Matrix, créez automatiquement des salons d'incident privés, invitez les intervenants et agissez sur les incidents directement depuis Matrix par commandes bot ou réactions.

:::cards
- [Connecter Matrix](#connecter-matrix): Créez un compte bot sur votre serveur Matrix puis connectez le projet.
- [Connecter votre propre compte](#connecter-votre-propre-compte-matrix): Liez votre identifiant Matrix pour exécuter les commandes bot en votre nom.
- [Règles de notification](#règles-de-notification): Publiez dans des salons existants ou créez un salon dédié par incident.
- [Commandes bot et Appservice](#commandes-bot-et-appservice): Configurez Synapse ou Dendrite pour `!ack`, `!resolve`, `!note` et les réactions emoji.
- [Réseau, AC interne et E2EE](#réseau-ac-interne-et-e2ee): Réseau auto-hébergé, confiance en une AC personnalisée et conseils sur le chiffrement des salons.
:::

## Fonctionnement

```mermaid title="D'un événement OneUptime à un salon Matrix"
flowchart TB
    event["Incident, alerte ou événement<br/>créé ou modifié"] --> rules{"Règles de notification<br/>dont les conditions correspondent"}
    rules -->|"Créer un salon<br/>par événement"| own["Salon d'incident privé<br/>avec intervenants invités"]
    rules -->|"Publier dans des salons existants"| existing["Vos salons Matrix existants"]
    own --> message["Message formaté via<br/>/_matrix/client/v3"]
    existing --> message
    message -->|"L'intervenant envoie !ack,<br/>!resolve, !note ou réagit"| change["Appservice transmet l'événement<br/>à OneUptime en son nom"]
```

Deux connexions assurent le fonctionnement :

- **La connexion du projet**, configurée une seule fois : un utilisateur bot Matrix dédié (par exemple `@oneuptime-bot:matrix.internal.gov`) dont le jeton d'accès est stocké chiffré au repos sur le serveur OneUptime. Il publie les messages, crée les salons d'incident et invite les intervenants via l'API Client-Serveur standard de Matrix (`/_matrix/client/v3`).
- **La connexion personnelle**: chaque intervenant relie son identifiant Matrix (`@alice:matrix.internal.gov`) via un lien de vérification à usage unique envoyé par message direct. Les commandes et réactions entrantes s'exécutent avec les propres autorisations de projet de cet intervenant dans OneUptime.

## Avant de commencer

- **Un rôle qui peut connecter le projet :** **Propriétaire du projet**, **Administrateur du projet** ou **Membre du projet**. La déconnexion requiert **Propriétaire du projet** ou **Administrateur du projet**.
- **Un serveur Matrix** (Synapse, Dendrite, Conduit, ou une instance gérée Element, Tchap ou BwMessenger) sur lequel vous pouvez créer un compte bot dédié et obtenir son jeton d'accès.
- **Salons d'incident non chiffrés** (recommandé pour les salons d'incident pilotés par bot) ou un proxy de chiffrement local tel que Pantalaimon si la politique de votre serveur Matrix impose le chiffrement de bout en bout (E2EE) sur tous les salons.

OneUptime communique directement avec votre serveur Matrix sans relais cloud externe ni service tiers.

## Connecter Matrix

:::steps
### Créer un compte bot dédié sur votre serveur Matrix

Enregistrez un utilisateur bot dédié sur votre serveur Matrix (par exemple `@oneuptime-bot:matrix.internal.gov`) et générez pour lui un jeton d'accès longue durée. Ne réutilisez pas le compte personnel d'un utilisateur humain.

### Inviter le bot dans les salons existants

Invitez l'utilisateur bot dans chaque salon Matrix existant où OneUptime doit publier. Pour les salons que OneUptime crée automatiquement par incident ou alerte, le bot en est déjà le créateur et y reste présent.

### Tester et connecter dans OneUptime

Ouvrez **Paramètres du projet** > **Espace de travail** > **Matrix**. Cliquez sur **Tester la connexion** pour vérifier l'URL de votre serveur Matrix (ex. `https://matrix.internal.gov`) et le jeton d'accès du bot auprès de `/_matrix/client/v3/account/whoami` sans enregistrer. Cliquez ensuite sur **Connecter Matrix**, renseignez l'URL du serveur Matrix et le jeton d'accès du bot, puis dépliez éventuellement **Plus de champs** pour définir :

- **Visibilité par défaut des salons**: **Privé (sur invitation uniquement)** (par défaut) ou **Public** pour les salons d'incident créés automatiquement.
- **URL du client web**: votre URL web Element, Tchap ou BwMessenger (ex. `https://element.internal.gov`) afin que les boutons **Ouvrir dans Matrix** ouvrent les salons dans votre propre client plutôt que dans `matrix.to`.
- **Jeton HS Appservice**: le `hs_token` de votre enregistrement Appservice Matrix si vous voulez des commandes bot et des réactions emoji entrantes.

Tant qu'aucun espace de travail n'est connecté, la section **Espace de travail** des menus Incidents, Alertes, Maintenance planifiée, Moniteurs et Astreinte contient **Connecter un espace de travail**, qui mène aussi ici.

### Ajouter une règle de notification

Allez dans **Incidents** > **Espace de travail** > **Matrix** (ou Alertes, Moniteurs, Astreinte, Maintenance planifiée, Événements de sécurité ou SLO) et créez une règle. La section **Espace de travail** ne liste que les espaces de discussion que votre projet a connectés, donc **Matrix** y apparaît dès qu'il est connecté. Voir [Règles de notification](#règles-de-notification).
:::

Le jeton d'accès du bot et le `hs_token` Appservice sont stockés chiffrés uniquement sur le serveur OneUptime et ne sont jamais renvoyés au navigateur.

## Connecter votre propre compte Matrix

Pour exécuter les commandes bot (`!ack`, `!resolve`, `!note`) en votre nom et permettre à OneUptime de vous inviter dans les salons d'incident créés automatiquement, liez votre identifiant Matrix :

:::steps
### Demander un lien de vérification

Ouvrez **Paramètres utilisateur** > **Espace de travail** > **Matrix**, cliquez sur **Connectez votre compte Matrix** et saisissez votre identifiant Matrix complet (par exemple `@alice:matrix.internal.gov`).

### Ouvrir le lien depuis vos messages directs Matrix

OneUptime vous invite dans un salon de messages directs et y envoie un lien de vérification, chaque lien dans un nouveau salon. Ouvrez ce lien dans le même navigateur sous 15 minutes.
:::

Chaque lien de vérification est à usage unique, lié à la session navigateur qui l'a demandé et expire après 15 minutes. Personne ne peut lier le compte Matrix d'une autre personne sans contrôler à la fois la session OneUptime et le compte Matrix.

## Règles de notification

Les règles de notification Matrix s'appliquent aux sept produits sous **Espace de travail** > **Matrix** : **Incidents** (y compris Épisodes d'incident et Résumés), **Alertes** (y compris Épisodes d'alerte et Résumés), **Maintenance planifiée**, **Moniteurs**, **Astreinte**, **Événements de sécurité** et **SLO**. Voir [Règles de notification](/docs/workspace-connections/slack#règles-de-notification) pour le détail complet des conditions et des règles.

- **Salons existants**: indiquez les noms de salons, alias (`#ops:matrix.internal.gov`) ou identifiants canoniques (`!roomid:matrix.internal.gov`) séparés par des virgules.
- **Salons d'incident automatiques**: OneUptime crée un salon Matrix par incident, alerte, épisode ou événement de maintenance selon la visibilité par défaut des salons du projet (par défaut, privé sur invitation uniquement), invite les intervenants qui ont lié leur compte Matrix et ajoute un bouton **Ouvrir dans Matrix** ainsi qu'une carte des membres **Salon Matrix** sur la page de l'enregistrement.
- **Sujets de salon**: un salon que OneUptime crée pour un incident, une alerte, un épisode ou un événement de maintenance indique dans son sujet où en est l'enregistrement, et change avec lui, comme le fait le sujet d'un canal Slack : voir [Sujets de canal](/docs/workspace-connections/slack#sujets-de-canal). Pour laisser le sujet aux personnes, désactivez **Tenir à jour le sujet du canal** sous **Plus de champs** à l'étape **Destination** de la règle.
- **Descriptions longues**: le message qui annonce un enregistrement contient toute sa description. Pour que les longues n'arrivent pas dans un salon, choisissez **Premières lignes** ou **Aucune description** sous **Description dans les messages** dans la règle : voir [Descriptions dans les messages](/docs/workspace-connections/slack#descriptions-dans-les-messages).
- **Messages formatés**: OneUptime publie chaque mise à jour à la fois en texte brut (`body`) et en HTML assaini `org.matrix.custom.html` (`formatted_body`), tout en neutralisant `@room` dans les titres ou descriptions d'incident cités afin qu'un texte non fiable ne notifie jamais tout un salon.

## Commandes bot et Appservice

Pour permettre aux intervenants de prendre en compte, de résoudre ou de commenter des incidents directement depuis les salons Matrix, enregistrez OneUptime comme Application Service (Appservice) Matrix sur Synapse ou Dendrite.

### Commandes et réactions prises en charge

Dans tout salon Matrix créé par ou lié à un incident, une alerte, un épisode d'incident ou un épisode d'alerte :

| Action dans Matrix | Effet dans OneUptime |
| --- | --- |
| `!ack` ou `!acknowledge` | Prend en compte l'incident, l'alerte ou l'épisode lié au nom de l'expéditeur. |
| `!resolve` | Résout l'incident, l'alerte ou l'épisode lié au nom de l'expéditeur. |
| `!note <message>` | Ajoute une note interne privée à l'incident, l'alerte ou l'épisode lié. |
| `!help` | Publie la liste des commandes disponibles dans le salon. |
| Réagir avec 👀 ou 👍 | Prend en compte l'incident, l'alerte ou l'épisode lié. |
| Réagir avec ✅ | Résout l'incident, l'alerte ou l'épisode lié. |

### Enregistrement Appservice Synapse

Générez un `as_token` et un `hs_token` aléatoires, sauvegardez le fichier d'enregistrement sur votre serveur Synapse et reportez le même `hs_token` sous **Plus de champs** dans **Paramètres du projet** > **Espace de travail** > **Matrix** :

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

Référencez ce fichier dans le `homeserver.yaml` de Synapse sous `app_service_config_files`, puis rechargez Synapse :

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime vérifie le `hs_token` Appservice sur chaque requête `PUT /_matrix/app/v1/transactions/:txnId` par une comparaison en temps constant, déduplique les identifiants de transaction, ignore les événements émis par le bot lui-même pour éviter toute boucle et applique les autorisations de projet de l'utilisateur OneUptime lié à l'expéditeur avant de modifier un incident ou une alerte.

## Réseau, AC interne et E2EE

- **Réseaux privés et déploiements air-gap**: OneUptime appelle directement votre serveur Matrix en HTTPS. Sur les installations auto-hébergées qui ciblent des serveurs Matrix internes / RFC 1918, définissez `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` ou ajoutez l'hôte de votre serveur Matrix à `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **PKI d'entreprise interne / AC personnalisée**: Si votre serveur Matrix utilise des certificats émis par une autorité de certification interne, configurez `ssl.trustedCaBundle` dans Helm ou `NODE_EXTRA_CA_CERTS` dans Docker Compose. Le client Matrix sortant de OneUptime fait automatiquement confiance au bundle d'AC que vous avez configuré. Voir [Installation air-gap](/docs/installation/air-gapped).
- **Chiffrement de bout en bout (E2EE)**: L'API Client-Serveur standard de Matrix publie des événements `m.room.message` en clair. Pour les salons d'incident, désactivez le chiffrement de salon sur les salons d'incident créés pour OneUptime afin que le bot puisse lire et publier nativement sans gestion des clés d'appareil. Si votre politique de sécurité exige l'E2EE sur chaque salon (par exemple dans des espaces Tchap ou BwMessenger stricts), placez [Pantalaimon](https://github.com/matrix-org/pantalaimon) comme proxy inverse compatible E2EE entre OneUptime et votre serveur Matrix, et faites pointer l'**URL du serveur Matrix** de OneUptime vers Pantalaimon.

## Dépannage

| Symptôme | Action recommandée |
| --- | --- |
| **Tester la connexion** échoue avec `401` / `M_UNKNOWN_TOKEN` | Régénérez le jeton d'accès du bot sur votre serveur Matrix puis reconnectez-le sous **Paramètres du projet** > **Espace de travail** > **Matrix**. |
| Les publications échouent avec `403` / `M_FORBIDDEN` | Invitez l'utilisateur bot dans le salon Matrix cible, ou vérifiez les niveaux de pouvoir du salon afin que le bot soit autorisé à envoyer des événements `m.room.message` et à inviter des utilisateurs. |
| Erreur de certificat TLS sur un serveur interne | Ajoutez votre certificat AC interne dans `ssl.trustedCaBundle` (Helm) ou `NODE_EXTRA_CA_CERTS` (Docker Compose) puis redémarrez OneUptime. |
| Les commandes bot (`!ack`, `!resolve`, `!note`) ne répondent pas | Vérifiez que l'`url` et le `hs_token` Appservice correspondent à ceux de **Paramètres du projet** > **Espace de travail** > **Matrix**, assurez-vous que Synapse peut joindre OneUptime en HTTPS et confirmez que l'intervenant a lié son identifiant Matrix dans **Paramètres utilisateur** > **Espace de travail** > **Matrix**. |
| Messages impossibles à déchiffrer | Les salons d'incident dans lesquels le bot publie directement doivent être non chiffrés, ou le trafic doit passer par un démon E2EE tel que Pantalaimon. |

## Étapes suivantes

:::cards
- [Slack](/docs/workspace-connections/slack): Guide complet des conditions des règles de notification d'espace de travail et des résumés.
- [Mattermost](/docs/workspace-connections/mattermost): Référence d'intégration de messagerie auto-hébergée.
- [Installation air-gap](/docs/installation/air-gapped): Exécuter OneUptime hors ligne avec une PKI interne et des registres privés.
:::
