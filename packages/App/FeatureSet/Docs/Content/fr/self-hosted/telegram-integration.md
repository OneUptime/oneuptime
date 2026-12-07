# Intégration Telegram

Connectez un bot [Telegram](https://telegram.org) à votre serveur OneUptime auto-hébergé afin que les personnes d'astreinte reçoivent les alertes, les incidents et les mises à jour directement dans Telegram. La configuration prend environ une minute avec [@BotFather](https://t.me/BotFather) et fonctionne immédiatement derrière un VPN ou un pare-feu, sans port entrant et sans commande `curl`.

:::cards
- [Connecter votre bot](#connecter-votre-bot) : Créez un bot avec `@BotFather` et connectez-le en une étape.
- [Envoyer un message de test](#envoyer-un-message-de-test) : Confirmez que votre bot peut livrer un message dans un chat Telegram.
- [Activer Telegram pour les projets](#activer-telegram-pour-les-projets) : Activez Telegram par projet et liez les comptes.
- [Interrogation vs webhook](#interrogation-vs-webhook) : Comment OneUptime reçoit les messages de vérification `/start`.
- [Dépannage](#dépannage) : Erreurs Telegram courantes et comment les corriger.
:::

## Fonctionnement

```mermaid title="Liaison et alertes via votre bot Telegram"
flowchart TB
    responder["Astreinte envoie<br/>/start code"] --> telegram["API Telegram Bot"]
    telegram -->|"Interrogation ou webhook"| oneuptime["OneUptime"]
    oneuptime -->|"HTTPS sortant"| alert["Alerte dans le chat<br/>de la personne"]
```

L'envoi d'alertes utilise toujours une connexion HTTPS sortante depuis OneUptime vers `api.telegram.org`. Pour lier un compte Telegram personnel, chaque personne envoie `/start <code>` à votre bot afin que OneUptime capture son identifiant de chat. Par défaut, OneUptime interroge Telegram en HTTPS sortant (**Poll Telegram for Messages**), si bien qu'aucun accès entrant vers votre serveur n'est nécessaire.

## Connecter votre bot

:::steps
### Créer un bot dans Telegram

Ouvrez Telegram, discutez avec [@BotFather](https://t.me/BotFather) et envoyez `/newbot`. Suivez les invites pour choisir un nom d'affichage et un nom d'utilisateur se terminant par `bot` (par exemple, `OneUptimeAlertsBot`). Copiez le jeton renvoyé par BotFather, tel que `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`.

### Coller le jeton dans OneUptime

Dans le tableau de bord d'administration, ouvrez **Paramètres → Telegram**, collez le jeton dans **Bot Token** et cliquez sur **Connect Bot**.

OneUptime vérifie le jeton auprès de Telegram, renseigne automatiquement le nom d'utilisateur de votre bot et active **Poll Telegram for Messages**.
:::

Si votre serveur ne peut pas joindre `api.telegram.org` lors de l'enregistrement, cliquez sur **Enter bot username manually** sous le champ du jeton pour enregistrer directement **Bot Token** et **Bot Username**.

## Envoyer un message de test

:::steps
### Démarrer une discussion avec votre bot

Ouvrez votre bot dans Telegram (cliquez sur le lien `@username` en haut de la carte **Telegram Bot**) et envoyez `/start`. Telegram n'autorise un bot à écrire à une personne qu'une fois qu'elle a démarré une discussion avec lui.

### Trouver votre identifiant de chat

Envoyez n'importe quel message à [@userinfobot](https://t.me/userinfobot) dans Telegram pour obtenir votre identifiant de chat numérique.

### Envoyer le test

Saisissez cet identifiant dans **Send Test Message** et cliquez sur **Send Test Message**. Vérifiez que le message de test arrive bien dans Telegram.
:::

## Activer Telegram pour les projets

:::steps
### Activer Telegram dans chaque projet

Telegram est désactivé par défaut dans chaque nouveau projet. Un Propriétaire du projet, un **Administrateur de la facturation** ou une personne disposant de **Manage Billing** active **Telegram** dans **Paramètres du projet → Notifications → Canaux de notification**. Un Administrateur du projet ne peut pas modifier cet interrupteur.

### Les personnes d'astreinte lient leur compte

Les membres de l'équipe ouvrent **Paramètres utilisateur → Méthodes de notification → Telegram** et cliquent sur **Add Telegram Account**. La boîte de dialogue **Verify Telegram Account** s'ouvre immédiatement afin qu'ils puissent scanner le QR code, cliquer sur **Open in Telegram** ou copier la commande `/start` dans Telegram, puis cliquer sur **I've sent the message — check**.

### Choisir les événements et les règles d'astreinte

La vérification du compte ajoute immédiatement des règles d'astreinte par défaut. Chaque personne peut choisir les mises à jour reçues sur Telegram dans **Paramètres utilisateur → Paramètres de notification** et ajuster son ordre d'appel dans **Paramètres utilisateur → Comment me joindre**.
:::

## Interrogation vs webhook

Les utilisateurs lient leur compte Telegram en envoyant `/start <code>` à votre bot. OneUptime peut recevoir ces messages de deux façons :

| Mode | Idéal pour | Accès entrant requis |
| --- | --- | --- |
| **Poll Telegram for Messages** (par défaut) | Presque toutes les installations, y compris derrière un VPN ou un pare-feu | Aucun (HTTPS sortant uniquement) |
| **Webhook** (optionnel) | Installations publiques en HTTPS qui préfèrent la réception push par Telegram | `POST /api/notification/telegram/webhook` en HTTPS |

### Interrogation (recommandé)

**Connect Bot** active automatiquement **Poll Telegram for Messages**. OneUptime récupère les nouveaux messages `/start` auprès de Telegram toutes les quelques secondes en HTTPS sortant, sans secret de webhook et sans règle de pare-feu entrante. Si un webhook était précédemment enregistré pour le bot, OneUptime le supprime automatiquement car Telegram livre les mises à jour d'un bot soit via webhook, soit via `getUpdates`, jamais les deux.

### Webhook (optionnel)

Si votre serveur est accessible en HTTPS public et que vous préférez que Telegram pousse les messages `/start` directement vers OneUptime :

:::steps
### Ouvrir More settings

Dans **Admin Dashboard → Paramètres → Telegram**, dépliez **More settings** en bas de la page.

### Désactiver l'interrogation

Désactivez **Poll Telegram for Messages**.

### Enregistrer le webhook en un clic

Cliquez sur **Register Webhook**. OneUptime génère un jeton secret robuste de 43 caractères, l'enregistre et appelle automatiquement l'API `setWebhook` de Telegram pour `POST /api/notification/telegram/webhook`.
:::

Dans cette même section, vous pouvez cliquer sur **Check Status** pour consulter l'URL enregistrée chez Telegram, les mises à jour en attente et la dernière erreur de livraison, cliquer sur **Rotate Secret** pour générer un nouveau secret `X-Telegram-Bot-Api-Secret-Token` et mettre à jour Telegram, ou déplier **Show manual curl command** si vous enregistrez le webhook via une URL de proxy inverse personnalisée.

Telegram envoie ses requêtes webhook depuis `149.154.160.0/20` et `91.108.4.0/22` ; les pare-feu peuvent donc limiter l'accès entrant à ces plages. Voir [Derrière un VPN ou un pare-feu](/docs/self-hosted/behind-a-firewall#telegram).

## Dépannage

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram empêche un bot d'envoyer un message à un utilisateur tant que celui-ci n'a pas démarré une discussion avec le bot. Ouvrez votre bot dans Telegram, envoyez `/start`, puis réessayez **Send Test Message**.
:::

:::details "Telegram did not accept this bot token" ou "Unauthorized"
Vérifiez que vous avez copié le jeton complet depuis `@BotFather` (`digits:characters`), sans espaces ni texte autour. Si le jeton a été révoqué dans `@BotFather`, cliquez sur **Edit Bot** et enregistrez le jeton actuel.
:::

:::details Les membres de l'équipe ne peuvent pas ajouter de compte Telegram dans un projet
Telegram est désactivé par défaut dans chaque projet. Demandez à un Propriétaire du projet, un **Administrateur de la facturation** ou une personne disposant de **Manage Billing** d'activer **Telegram** dans **Paramètres du projet → Notifications → Canaux de notification**.
:::

:::details La vérification du compte reste sur « Still waiting »
Dépliez **More settings** dans **Admin Dashboard → Paramètres → Telegram**. Si **Poll Telegram for Messages** est activé, vérifiez que le serveur peut joindre `api.telegram.org` en HTTPS. Si vous utilisez un webhook, cliquez sur **Check Status** pour vérifier que Telegram atteint votre point de terminaison HTTPS sans erreur de certificat ni de pare-feu.
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram livre uniquement les webhooks vers des points de terminaison HTTPS publics munis d'un certificat TLS reconnu. Gardez **Poll Telegram for Messages** activé si votre serveur OneUptime fonctionne en HTTP simple ou sur un réseau privé.
:::

## Étapes suivantes

:::cards
- [Méthodes de notification](/docs/notifications/notification-methods) : Comment les personnes d'astreinte lient et vérifient leur compte Telegram.
- [Derrière un VPN ou un pare-feu](/docs/self-hosted/behind-a-firewall#telegram) : Gardez OneUptime hors de l'Internet public tout en utilisant les alertes Telegram.
- [Étape de flux de travail Telegram](/docs/integrations/telegram) : Publiez les alertes et incidents dans un groupe ou un canal Telegram depuis un flux de travail.
- [Métriques de livraison des notifications](/docs/self-hosted/notification-delivery-metrics) : Mesurez les taux de livraison et les échecs Telegram.
:::
