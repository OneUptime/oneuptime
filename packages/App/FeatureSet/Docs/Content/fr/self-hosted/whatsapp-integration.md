# Intégration WhatsApp

Connectez votre compte [Meta WhatsApp Business Platform](https://business.facebook.com/) à votre serveur OneUptime auto-hébergé afin que les personnes d'astreinte reçoivent alertes, incidents et codes de vérification via WhatsApp. L'envoi d'alertes ne demande que deux identifiants — un **Access Token** permanent et votre **Phone Number ID** numérique — et fonctionne en HTTPS sortant sans port entrant.

:::cards
- [Connecter Meta WhatsApp](#connecter-meta-whatsapp): Créez un jeton System User et vérifiez vos identifiants en une étape.
- [Approuver les modèles de messages](#approuver-les-modèles-de-messages): Commencez par les deux modèles essentiels et vérifiez le statut d'approbation en direct.
- [Envoyer un message de test](#envoyer-un-message-de-test): Confirmez la livraison avec `oneuptime_test_notification`.
- [Activer WhatsApp pour les projets](#activer-whatsapp-pour-les-projets): Activez WhatsApp par projet pour que l'équipe vérifie ses numéros.
- [Webhooks de statut de livraison (facultatif)](#webhooks-de-statut-de-livraison-facultatif): Suivez les accusés Delivered, Read et Failed envoyés par Meta.
- [Dépannage](#dépannage): Erreurs Meta WhatsApp courantes et comment les corriger.
:::

## Fonctionnement

```mermaid title="Envoi d'alertes et mises à jour facultatives via Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"HTTPS sortant<br/>(message modèle)"| meta["Meta Graph API"]
    meta --> responder["WhatsApp de l'intervenant"]
    meta -.->|"Webhook signé facultatif<br/>(Delivered / Read / Failed)"| oneuptime
```

Chaque alerte et code de vérification sortant est envoyé en HTTPS sortant depuis OneUptime vers `graph.facebook.com`. Meta impose un modèle de message approuvé pour tout message WhatsApp initié par l'entreprise. Les webhooks de statut de livraison sont facultatifs : sans eux, les alertes partent normalement ; avec eux, OneUptime enregistre `Delivered`, `Read` et `Failed` dans les journaux WhatsApp et les chronologies d'astreinte.

## Connecter Meta WhatsApp

:::steps
### Créer un jeton System User dans Meta Business Manager

Connectez-vous à [Meta Business Manager](https://business.facebook.com/), ouvrez **Business Settings → Accounts → WhatsApp Accounts** et sélectionnez le compte propriétaire de votre numéro expéditeur approuvé. Dans **Business Settings → Users → System Users**, créez un utilisateur système **Admin**, affectez-le à ce compte WhatsApp Business et générez un jeton permanent avec les permissions `whatsapp_business_messaging` et `whatsapp_business_management`.

### Copier votre Access Token et votre Phone Number ID

Copiez le **Access Token** permanent et le **Phone Number ID** numérique de votre numéro expéditeur depuis Meta WhatsApp Manager. Veillez à copier le **Phone Number ID** numérique et non le numéro de téléphone formaté.

### Connecter dans le Tableau de bord d'administration

Dans le Tableau de bord d'administration, ouvrez **Paramètres → WhatsApp**, collez **Access Token** et **Phone Number ID**, puis cliquez sur **Connect WhatsApp**.

OneUptime vérifie les deux identifiants en direct auprès de Meta Graph API avant de les enregistrer. Si votre serveur ne peut pas joindre `graph.facebook.com` lors de l'enregistrement, cliquez sur **Save credentials without verifying** sous **Connect WhatsApp**.
:::

## Approuver les modèles de messages

Meta bloque tout message modèle WhatsApp tant qu'un modèle portant exactement le même nom, la langue (`en`) et les variables n'est pas approuvé dans [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/).

Commencez par ces deux modèles essentiels :

| Nom du modèle | Catégorie | Utilisé pour |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** dans **Tableau de bord d'administration → Paramètres → WhatsApp** |
| `oneuptime_verification_code` | Authentication | Codes de vérification à 6 chiffres lorsqu'un intervenant ajoute un numéro WhatsApp |

Dans **Tableau de bord d'administration → Paramètres → WhatsApp**, les deux modèles essentiels figurent dans la carte **Message Templates** avec des boutons de copie en un clic pour le nom et le texte. Cliquez sur **Browse All Templates** pour rechercher et copier tous les modèles d'astreinte et de propriétaire.

### Vérifier le statut d'approbation en direct

Dépliez **More settings**, cliquez sur **Edit Meta IDs** et enregistrez votre **Business Account ID** numérique (WABA ID) depuis **Business Settings → Business Info** (ou **Business Settings → WhatsApp Accounts → Settings**). Cliquez ensuite sur **Check Approval Status** dans **Message Templates** pour afficher les compteurs Approved, Pending, Missing et Rejected depuis Meta Graph API.

## Envoyer un message de test

:::steps
### Confirmer que le modèle de test est approuvé

Assurez-vous que `oneuptime_test_notification` est approuvé dans Meta WhatsApp Manager.

### Envoyer le test

Dans **Send Test Message**, saisissez un numéro destinataire au format international E.164 complet (par exemple `+11234567890`) et cliquez sur **Send Test Message**. Confirmez la réception dans WhatsApp.
:::

## Activer WhatsApp pour les projets

:::steps
### Activer WhatsApp dans chaque projet

WhatsApp est désactivé par défaut dans chaque nouveau projet. Un Propriétaire du projet, un **Billing Admin** ou une personne disposant de **Manage Billing** active **WhatsApp** dans **Paramètres du projet → Notifications → Canaux de notification**. Un Administrateur du projet ne peut pas modifier ce réglage.

### Les intervenants ajoutent et vérifient leurs numéros

Les membres de l'équipe ouvrent **Paramètres utilisateur → Méthodes de notification → WhatsApp**, cliquent sur **Add WhatsApp Number** et saisissent le code à 6 chiffres envoyé via `oneuptime_verification_code`.

### Choisir les événements et règles d'astreinte

La vérification ajoute immédiatement des règles d'astreinte par défaut. Les intervenants choisissent leurs notifications WhatsApp dans **Paramètres utilisateur → Paramètres de notification** et règlent leur escalade dans **Paramètres utilisateur → Comment me joindre**.
:::

## Webhooks de statut de livraison (facultatif)

Les alertes et codes de vérification fonctionnent sans webhooks. Si votre serveur est joignable en HTTPS public et que vous souhaitez que Meta renvoie les statuts `Delivered`, `Read` et `Failed` à OneUptime :

:::steps
### Générer un Verify Token et enregistrer votre App Secret

Dans **Tableau de bord d'administration → Paramètres → WhatsApp**, dépliez **More settings** en bas de la page. Cliquez sur **Generate Verify Token** afin que OneUptime génère et enregistre un **Webhook Verify Token** robuste. Ouvrez ensuite [Meta for Developers](https://developers.facebook.com/apps/), copiez votre **App Secret** depuis **Settings → Basic** et enregistrez-le via **Edit Webhook Settings**.

### S'abonner dans Meta for Developers

Dans votre application Meta, ouvrez **WhatsApp → Configuration → Webhooks** et cliquez sur **Configure**. Collez **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) et votre **Webhook Verify Token**, validez puis abonnez-vous au champ `messages`.
:::

OneUptime vérifie l'en-tête `X-Hub-Signature-256` sur chaque requête entrante `POST /api/notification/whatsapp/webhook` à l'aide de votre **App Secret** et rejette toute requête non signée ou invalide. Consultez [Derrière un VPN ou un pare-feu](/docs/self-hosted/behind-a-firewall#whatsapp) pour le pare-feu.

## Dépannage

:::details « Meta rejected this access token » ou erreur de jeton expiré
Les jetons temporaires de la page API Setup de Meta expirent après 24 heures. Générez un jeton permanent pour un System User **Admin** dans Meta Business Manager avec les permissions `whatsapp_business_messaging` et `whatsapp_business_management`, puis cliquez sur **Edit Credentials** pour le mettre à jour.
:::

:::details « Template name does not exist in the translation » lors d’un test
Créez `oneuptime_test_notification` (langue `en`) dans Meta WhatsApp Manager et attendez l'approbation de Meta. Enregistrez votre **Business Account ID** et cliquez sur **Check Approval Status** pour confirmer que Meta l'indique comme **Approved**.
:::

:::details Les membres de l'équipe ne peuvent pas ajouter de numéro WhatsApp dans un projet
WhatsApp est désactivé par défaut dans chaque projet. Demandez à un Propriétaire du projet, un **Billing Admin** ou une personne ayant **Manage Billing** d'activer **WhatsApp** dans **Paramètres du projet → Notifications → Canaux de notification**.
:::

:::details Les statuts de livraison restent sur « Sent » au lieu de « Delivered » ou « Read »
Dépliez **More settings** dans **Tableau de bord d'administration → Paramètres → WhatsApp** et vérifiez que **Webhook Verify Token** et **App Secret** sont renseignés, que votre serveur est accessible en HTTPS public sur `/api/notification/whatsapp/webhook` et que votre application Meta est abonnée au champ webhook `messages`.
:::

## Étapes suivantes

:::cards
- [Méthodes de notification](/docs/notifications/notification-methods): Comment les intervenants ajoutent et vérifient leurs numéros WhatsApp.
- [Derrière un VPN ou un pare-feu](/docs/self-hosted/behind-a-firewall#whatsapp): Gardez OneUptime hors d'internet public tout en envoyant des alertes WhatsApp.
- [Métriques de livraison des notifications](/docs/self-hosted/notification-delivery-metrics): Mesurez les taux de livraison et les échecs WhatsApp.
- [Intégration Telegram](/docs/self-hosted/telegram-integration): Connectez un bot Telegram en complément de WhatsApp.
:::
