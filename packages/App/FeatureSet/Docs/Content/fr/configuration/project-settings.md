# Paramètres du projet

Les paramètres du projet contiennent ce qui s'applique au projet entier : son nom, les outils auxquels il se connecte, ses clés, la façon dont les personnes se connectent, sa facturation et sa piste d'audit. Vous réglez l'essentiel une fois et y revenez rarement. Cette page en est une carte, et couvre les paramètres qui n'ont pas de page à eux : les détails du projet, les étiquettes et la suppression du projet.

:::cards
- [Trouver un paramètre](#trouver-un-paramètre): Ce que contient chaque section du menu latéral.
- [Les détails du projet](#les-détails-du-projet): Son nom, son ID et l'accès du support.
- [Noms uniques](#noms-uniques): Si deux enregistrements d'un même type peuvent partager un nom.
- [Produits](#produits): Les produits que ce projet affiche, et ceux qu'il masque.
- [Étiquettes](#étiquettes): Des marqueurs pour les ressources, les autorisations et les règles.
- [Supprimer le projet](#supprimer-le-projet): Ce qu'il faut, et ce qui part avec.
:::

## Ouvrir les paramètres du projet

Allez dans **Produits → Paramètres → Paramètres du projet**. Le menu latéral regroupe les pages en sections, et seule **Basique** est ouverte au départ : cliquez sur le titre d'une section pour l'ouvrir. Une section s'ouvre d'elle-même sur toute page qu'elle contient.

```mermaid title="Ce que contiennent les paramètres du projet"
flowchart LR
    settings["Paramètres du projet"] --> project["Le projet : détails,<br/>étiquettes, imports"]
    settings --> connect["Ce qu'il connecte :<br/>chat, télémétrie, IA"]
    settings --> access["Qui entre : clés,<br/>domaines, connexion"]
    settings --> records["Argent et traces :<br/>facturation,<br/>journaux d'audit"]
```

## Avant de commencer

- **Un rôle qui peut modifier le projet.** Les Propriétaires du projet et les Administrateurs du projet modifient la plupart de ces paramètres. La facturation, les canaux de notification et la suppression du projet demandent davantage, comme le dit chaque section.
- **Sur OneUptime Cloud, le forfait qui inclut un paramètre.** Certains paramètres demandent un forfait : voir [Paramètres qui demandent un forfait](/docs/configuration/billing#paramètres-qui-demandent-un-forfait).

## Trouver un paramètre

| Section | Pages | Où en lire plus |
| --- | --- | --- |
| **Basique** | **Projet**, **Produits**, **Étiquettes**, **Connecter des sources de données**, **Intégration des membres** | [Les détails du projet](#les-détails-du-projet), [Noms uniques](#noms-uniques), [Produits](#produits), [Étiquettes](#étiquettes) |
| **Espace de travail** | **Slack**, **Microsoft Teams**, **Mattermost**, **Matrix**, **Règles de notification**, **Appels vidéo** | [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams), [Mattermost](/docs/workspace-connections/mattermost), [Matrix](/docs/workspace-connections/matrix), [Appels vidéo](/docs/workspace-connections/video-calls) |
| **Télémétrie & APM** | **Clés d'ingestion**, **Rétention des données**, **Confidentialité et masquage**, **Utilisation** | [Clés d'ingestion](/docs/telemetry/ingestion-keys), [Rétention des données](/docs/telemetry/data-retention), [Filtres de suppression et règles de masquage](/docs/telemetry/drop-filters-and-scrub-rules), [Utilisation de la télémétrie](/docs/telemetry/usage) |
| **Notifications** | **Canaux de notification**, **Journaux de notification**, **Applications mobiles** | [Notifications](#notifications) |
| **IA** | **Fonctionnalités IA**, **Fournisseurs LLM**, **Crédits IA**, **Serveur MCP**, **Serveurs MCP externes**, **Résultats IA**, **Activité IA** | [Fournisseurs LLM](/docs/ai/llm-provider), [Serveurs MCP externes](/docs/ai/external-mcp-servers), [Serveur MCP](/docs/ai/mcp-server), [AI SRE](/docs/ai/ai-sre#maîtrise-des-coûts) |
| **Avancé** | **Domaines**, **Clés API**, **Importer depuis un autre outil** | [Domaines personnalisés](/docs/status-pages/branding-and-domains#domaines-personnalisés), [Clés API](/docs/permissions/index#clés-dapi), [Quitter Opsgenie](/docs/moving-to-oneuptime/opsgenie) et les autres guides de migration |
| **Facturation et factures** | **Facturation**, **Factures** | [Facturation et utilisation](/docs/configuration/billing) |
| **Sécurité** | **SSO**, **SCIM**, **Journaux d'audit** | [SSO](/docs/identity/sso), [SCIM](/docs/identity/scim), [Journaux d'audit](/docs/configuration/audit-logs), [Export du journal d'audit](/docs/configuration/audit-log-export) |
| **Zone de danger** | **Supprimer le projet** | [Supprimer le projet](#supprimer-le-projet) |

**Facturation et factures** et **Crédits IA** n'existent que sur OneUptime Cloud : une installation auto-hébergée n'a pas de facturation.

## Les détails du projet

**Paramètres du projet → Basique → Projet** contient les cartes du projet : **Détails du projet**, **Noms uniques** et, sur OneUptime Cloud, **Accès du support client**.

**Détails du projet** montre le nom du projet et son ID :

- **Nom du projet** : cliquez sur **Modifier : Projet** pour renommer le projet. Un nom compte au moins 2 caractères. Renommer demande un Propriétaire du projet, ou l'autorisation de modifier le projet ou de gérer la facturation.
- **ID du projet** : copiez-le pour l'API, la CLI et Terraform, ou quand vous écrivez au support.
- **Résidence des données** : sur OneUptime Cloud, l'endroit où les données de votre projet doivent être conservées, quand OneUptime l'a enregistré. Seul OneUptime le définit.

**Accès du support client**, sur OneUptime Cloud, décide si l'équipe de support de OneUptime peut ouvrir le projet. Activez **Autoriser le support OneUptime à accéder à ce projet** quand vous voulez son aide : OneUptime demande d'abord, car le support peut alors voir et modifier tout le projet, et vous cliquez sur **Autoriser le support**. Désactivez-le une fois qu'il a terminé : c'est enregistré aussitôt. Les Propriétaires du projet et les Administrateurs du projet le modifient.

## Noms uniques

**Noms uniques**, dans **Paramètres du projet → Basique → Projet**, décide si deux enregistrements d'un même type peuvent partager un nom dans le projet. Tant que **Exiger des noms uniques** est activé, OneUptime refuse un nom qu'un autre enregistrement du même type porte déjà, qu'il soit saisi ici, envoyé via l'API ou défini dans Terraform, et quelles que soient sa casse et ses espaces : `API Health Check` et `api health check` sont un seul nom. L'interrupteur enregistre dès que vous le basculez. Les Propriétaires du projet et les Administrateurs du projet le modifient.

Il est activé dans un nouveau projet. Un projet qui existait avant son arrivée le garde désactivé, car les clients de l'API et les configurations Terraform du projet peuvent compter sur des noms qui se répètent : activez-le quand vous êtes prêt.

Sous l'interrupteur, la carte liste chaque nom que le projet porte déjà plusieurs fois, type par type, avec un lien vers chaque enregistrement et le jour de sa création. Un budget OpenStack s'ouvre sur la page **Dépenses** de son cloud, et un résumé d'espace de travail dans l'onglet **Résumé** de sa page Slack, Microsoft Teams, Mattermost ou Matrix. Les agents IA n'ont pas de page dans le tableau de bord : la carte les nomme donc sans lien, en le précisant. Activer l'interrupteur ne refuse rien de ce qui existe : ces enregistrements continuent de fonctionner jusqu'à ce que quelqu'un les renomme, et seuls un nouvel enregistrement ou un renommage ont besoin d'un nom qui leur est propre. Enregistrer de nouveau un enregistrement avec son propre nom, quelle que soit la casse, n'est pas un renommage.

La liste propre à chaque type signale aussi ces enregistrements, avec **Même nom qu'un autre élément de type moniteur** (ou modèle, clé, etc.) et le jour de création de chacun, et indique au-dessus de la liste combien il y en a. Une liste ne signale que les enregistrements que vous pouvez ouvrir.

Quel que soit l'état de l'interrupteur, un formulaire prévient pendant que vous saisissez un nom qu'un autre enregistrement de son type porte déjà, et propose un lien vers cet enregistrement. Tant que l'interrupteur est activé, l'avertissement dit aussi que l'enregistrement serait refusé.

L'interrupteur s'applique aux types que vous nommez et choisissez par leur nom : moniteurs, groupes de moniteurs, sondes, SLO, modèles d'incident, d'alerte, de maintenance et de page de statut, clés d'API, clés d'ingestion, rôles personnalisés, fournisseurs de LLM, pipelines, budgets et connexions. Les événements et les traces de ce qui s'est passé répètent leurs noms par nature et sont laissés de côté : incidents, alertes, épisodes, événements de maintenance et annonces de page de statut, de même que ce que OneUptime découvre, comme les hôtes et les pods. Les équipes, les étiquettes, les politiques d'astreinte, les plannings d'astreinte, les pages de statut, les flux de travail et quelques autres types ont un nom qui leur est propre dans chaque projet, quel que soit l'état de l'interrupteur.

Quand OneUptime nomme un enregistrement pour vous, comme un moniteur créé à partir d'une recommandation ou un moniteur importé, et que le nom est pris, il ajoute un numéro au lieu de le refuser : `API Health Check 2`.

## Produits

**Paramètres du projet → Basique → Produits** choisit les produits que ce projet affiche dans son menu **Produits**, sur l'accueil et dans la liste de la recherche. Chaque produit a un interrupteur qui enregistre dès que vous le basculez : activé, il affiche le produit. Les utilisateurs, les équipes et les paramètres du projet sont toujours affichés, et **Afficher tous les produits** les réaffiche tous.

Un produit masqué n'est pas désactivé. Il passe sous **Plus de produits**, la dernière ligne du menu **Produits** : la recherche le trouve toujours, ses pages et son API fonctionnent, et ses données continuent d'arriver. Quiconque l'a épinglé garde son épingle.

Sur un serveur auto-hébergé, un administrateur principal peut aussi désactiver un produit pour tous les projets, sous **Paramètres → Produits** dans l'Admin Dashboard (voir [N'exécuter que ce dont vous avez besoin](/docs/installation/docker-compose#nexécuter-que-ce-dont-vous-avez-besoin)). Un tel produit n'a pas d'interrupteur ici : il affiche **Désactivé sur ce serveur**, avec qui peut l'activer.

Chaque produit est affiché jusqu'à ce que quelqu'un le masque ici. Aucun produit n'est masqué de lui-même : ce qu'un Propriétaire du projet ou Administrateur du projet a dit vouloir faire du projet sur l'accueil ne prépare que les premières étapes, et un produit pas encore configuré reste à sa place dans le menu.

Chaque produit indique ce qu'il est pour ce projet : **Utilisée**, **Non configuré** ou, sur OneUptime Cloud, l'offre dont il a besoin. Quand un produit masqué commence à recevoir des données, l'accueil le signale aux Propriétaires du projet et aux Administrateurs du projet et propose **L'afficher** ou **Laisser masqué**.

Les Propriétaires du projet, les Administrateurs du projet et toute personne autorisée à modifier le projet la changent ; tous les autres membres du projet peuvent la consulter.

Sous **Moniteurs**, l'interrupteur **Groupes de moniteurs** ajoute les groupes de moniteurs au menu Moniteurs. Il est désactivé dans un nouveau projet, s'enregistre quand vous le basculez, et le désactiver ne supprime aucun groupe. Le modifier demande le rôle Propriétaire du projet, ou un rôle personnalisé avec l'autorisation Edit Project ou Manage Billing. Voir [Groupes de moniteurs](/docs/monitor/monitor-groups).

## Étiquettes

Les étiquettes sont des marqueurs que vous posez sur les moniteurs, les incidents, les pages de statut et d'autres ressources. Elles filtrent et regroupent les listes, et elles restreignent la portée des autorisations d'une équipe et des règles du projet.

:::steps
### Ouvrir les étiquettes

Allez dans **Paramètres du projet → Basique → Étiquettes**.

### Créer une étiquette

Cliquez sur **Créer : Étiquette**. Donnez-lui un **Nom** et, si vous le souhaitez, une **Description**. **Couleur de l'étiquette** est déjà choisie, une couleur qu'aucune étiquette de la page n'utilise encore : choisissez-en une autre si vous préférez. Cliquez sur **Créer : Étiquette** pour l'enregistrer.
:::

Sur OneUptime Cloud, créer et modifier des étiquettes demande le forfait Growth. Voir [Étiquettes](/docs/permissions/index#étiquettes) pour la façon dont les étiquettes restreignent les autorisations, et [Règles d'étiquettes et de propriétaires](/docs/configuration/label-and-owner-rules) pour étiqueter les ressources à leur création.

Dans une liste, les étiquettes d'un enregistrement s'affichent les unes sous les autres ; quand il y en a plus de quatre, les trois premières s'affichent avec un lien vers les autres. Partout où des étiquettes sont listées (dans les listes, sur la page d'un enregistrement et dans chaque sélecteur d'étiquettes), elles suivent l'ordre naturel : les étiquettes dont le nom commence par un nombre viennent d'abord, dans l'ordre de ce nombre (`2. Team` avant `10. Owner`), puis les autres par ordre alphabétique, majuscules et minuscules confondues. Pour choisir l'ordre de vos étiquettes, faites commencer leur nom par un nombre, comme `1. Category` et `2. Subcategory`.

### Archiver une étiquette

Pour retirer une étiquette, archivez-la depuis le menu **⋯** de sa ligne au lieu de la supprimer. Tout ce qui a l'étiquette la conserve, et vous pouvez toujours filtrer par celle-ci, mais personne ne peut plus l'ajouter à quoi que ce soit : chaque sélecteur d'étiquettes l'exclut, et l'API, Terraform et MCP la refusent. La boîte de dialogue liste les règles et permissions configurées pour utiliser l'étiquette, qui continuent à l'utiliser tant que vous ne les modifiez pas. Les étiquettes archivées sont listées à part, dans la section repliée **Étiquettes archivées**, où **Désarchiver** en remet une. **Supprimer** liste d'abord tout ce dont l'étiquette serait retirée, et propose **Archiver plutôt**.

**Utilisé par**, dans le menu de la ligne d'une étiquette, compte les enregistrements de chaque type qui portent l'étiquette, et les ouvre une page à la fois. Les enregistrements que vous ne pouvez pas ouvrir sont comptés, pas nommés.

Une étiquette qui porte le même nom qu'une autre étiquette, datant d'avant l'obligation de noms distincts, est marquée **Même nom qu'une autre étiquette**, et la liste indique combien il y en a : comparez où chacune est utilisée, avec **Utilisé par**, puis renommez l'une d'elles avec **Renommer** sur sa ligne.

## Notifications

**Paramètres du projet → Notifications** contient la façon dont le projet envoie ses notifications :

- **Canaux de notification** : la carte **Canaux de notification** active ou désactive les SMS, les appels téléphoniques, WhatsApp et Telegram pour le projet. Les quatre sont désactivés au départ. Un Propriétaire du projet, un **Administrateur de la facturation** ou une personne avec **Manage Billing** les active. La page contient aussi, repliés sous **Plus de paramètres**, la façon dont les membres sont alertés par défaut, dans **Séquence par défaut pour les nouveaux membres** et **Téléphone des personnes d'astreinte** (voir [La séquence par défaut](/docs/notifications/on-call-rules#la-séquence-par-défaut)), si les appels d'astreinte distinguent la messagerie vocale d'une personne, dans **Messagerie vocale des appels d'astreinte** (voir [Messagerie vocale des appels d'astreinte](/docs/self-hosted/twilio-integration#messagerie-vocale-des-appels-dastreinte)), ce que disent les appels d'astreinte à la place du titre, dans **Message des appels** (voir [Ce que dit un appel](/docs/notifications/on-call-rules#ce-que-dit-un-appel)), les propres serveurs de messagerie du projet, dans **Configurations SMTP personnalisées** (voir [SMTP](/docs/emails/smtp)), et son propre compte Twilio (voir [Intégration Twilio](/docs/self-hosted/twilio-integration)). Sur OneUptime Cloud, elle contient le solde qui paie ces messages : voir [Soldes prépayés](/docs/configuration/billing#soldes-prépayés).
- **Journaux de notification** : chaque notification que le projet a envoyée, avec un onglet par canal : **E-mail**, **SMS**, **WhatsApp**, **Telegram**, **Webhook**, **Appel**, **Push** et **Espace de travail**. L'onglet **Webhook** ne garde de chaque adresse que le schéma et l'hôte : le reste est le secret du webhook. Ce que signifie chaque statut : [Journaux de notification](/docs/notifications/notification-logs).
- **Applications mobiles** : où obtenir les applications iOS et Android. Voir [Vue d'ensemble des applications](/docs/mobile-desktop-apps/index).

## Supprimer le projet

Supprimer un projet supprime tout ce qu'il contient, pour chaque membre : ses moniteurs, ses incidents, ses pages de statut et sa configuration d'astreinte immédiatement, sa télémétrie sous 24 heures. Rien ne le ramène.

:::steps
### Ouvrir la zone de danger

Allez dans **Paramètres du projet → Zone de danger → Supprimer le projet**.

### Cliquer sur Supprimer le projet

Cliquez sur **Supprimer le projet**. Une boîte de dialogue vous demande de confirmer.

### Saisir le nom du projet

Saisissez le nom exactement tel qu'il est. **Supprimer le projet** reste verrouillé tant que vous ne l'avez pas fait. Sur OneUptime Cloud, la boîte de dialogue demande aussi pourquoi vous partez : la réponse est facultative.

### Confirmer

Cliquez sur **Supprimer le projet**. OneUptime supprime le projet et vous en fait sortir.
:::

> [!CAUTION]
> La suppression du projet est irréversible. Elle demande un Propriétaire du projet, ou l'autorisation de supprimer le projet.

Sur OneUptime Cloud, supprimer le projet est la façon de résilier son forfait : la facturation s'arrête quand le projet est supprimé. Un projet facturé via une marketplace cloud reçoit un dernier prélèvement pour son utilisation, et son achat sur la marketplace reste actif jusqu'à ce que vous l'y résiliiez.

## Dépannage

:::details Une section du menu latéral semble manquer
Toutes les sections sauf **Basique** sont repliées au départ. Cliquez sur le titre de la section pour l'ouvrir. Sur une installation auto-hébergée, il n'y a ni section **Facturation et factures** ni page **Crédits IA**.
:::

:::details Modifier : Projet est verrouillé
Renommer le projet demande un Propriétaire du projet, ou l'autorisation de modifier le projet ou de gérer la facturation. Le bouton verrouillé nomme l'autorisation qu'il vous faut.
:::

:::details Supprimer le projet reste verrouillé dans la boîte de dialogue
Saisissez le nom du projet exactement comme la boîte de dialogue l'affiche : la casse compte.
:::

:::details Un nom est refusé parce que le projet exige des noms uniques
Un autre enregistrement du même type porte ce nom, quelles que soient sa casse et ses espaces. Choisissez un autre nom, ou renommez d'abord l'autre enregistrement : **Noms uniques**, dans **Paramètres du projet → Basique → Projet**, liste les noms que le projet porte plusieurs fois, avec un lien vers chaque enregistrement. Si seul un enregistrement archivé porte ce nom, désarchivez-le ou choisissez un autre nom.
:::

## Étapes suivantes

:::cards
- [Inviter des personnes](/docs/permissions/inviting-people): Faire entrer votre équipe dans le projet.
- [Facturation et utilisation](/docs/configuration/billing): Votre forfait, vos moyens de paiement, vos factures et votre utilisation.
- [Journaux d'audit](/docs/configuration/audit-logs): Voir qui a modifié quoi dans le projet.
- [SSO](/docs/identity/sso): Laisser les personnes se connecter avec votre fournisseur d'identité.
:::
