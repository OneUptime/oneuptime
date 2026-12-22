# Créer des événements de maintenance

Planifiez une maintenance en deux étapes courtes : dites ce qui se passe et quand, puis ce que cela affecte et qui doit en être informé. Seul le titre doit être saisi ; tout le reste démarre avec une valeur par défaut raisonnable. Cette page parcourt le formulaire, ce qui se passe au moment où vous créez un événement, comment le modifier ensuite et comment créer des événements par le code.

:::cards
- [Créer un événement](#créer-un-événement): Deux étapes et une vérification.
- [Ce qui se passe à la création](#ce-qui-se-passe-à-la-création): Son numéro, ses règles, ses propriétaires et les premiers messages.
- [Publier plus tard](#publier-plus-tard): Le garder hors de vos pages de statut jusqu'à une date et une heure.
- [Modifier un événement ensuite](#modifier-un-événement-ensuite): Sa fenêtre, ses ressources, ses pages de statut et ses notes.
- [Créer des événements par le code](#créer-des-événements-par-le-code): L'API, Terraform, les flux de travail et le chat.
:::

## Comment ça marche

Le formulaire pose deux questions, une par étape, puis affiche tout dans une vérification avant de créer l'événement. L'événement commence dans votre état planifié, et sa page s'ouvre.

```mermaid title="Deux étapes et une vérification"
flowchart TB
    event["Événement<br/>quoi et quand"] --> resources["Ressources affectées<br/>ce qu'il touche"]
    resources --> review["Vérification<br/>relire chaque réponse"]
    review --> created["La page de l'événement<br/>dans Planifié"]
```

## Avant de commencer

- **Votre rôle.** Créer un événement requiert **Propriétaire du projet**, **Administrateur du projet**, **Membre du projet**, **Administrateur de la maintenance planifiée** ou **Membre de la maintenance planifiée**, ou un rôle personnalisé avec **Create Scheduled Maintenance**.
- **Vos pages de statut.** Pour informer vos clients, il vous faut une page de statut qui affiche les événements de maintenance. Voir [Vue d'ensemble des pages de statut](/docs/status-pages/index).

## Créer un événement

:::steps
### Ouvrir le formulaire

Allez dans **Maintenance planifiée → Tous les événements de maintenance** et cliquez sur **Créer un événement de maintenance**. Le formulaire s'ouvre sur sa première étape, **Détails de la maintenance**.

### Dire ce qui se passe et quand

Saisissez un **Titre** et ajoutez une **Description** si elle aide : elle est en Markdown et s'affiche sur vos pages de statut. **Commence le** est déjà réglé sur la prochaine heure pleine de votre horloge, et **Se termine le** une heure plus tard ; ne les changez que s'ils sont faux. Déplacer **Commence le** déplace **Se termine le** avec lui, pour que la fenêtre garde sa durée. **Propriétaires**, **Étiquettes** et **Bases de données Data Observability** attendent sous **Plus de champs**, repliés.

### Choisir ce qu'il affecte

Cliquez sur **Suivant** pour atteindre **Ressources affectées**. Choisissez les **Moniteurs** que les travaux touchent. Dès que vous en choisissez un, **Changer le statut du moniteur en** apparaît en dessous : le statut que prennent les moniteurs quand l'événement commence. Choisissez ensuite d'éventuelles **Autres ressources affectées**, comme des hôtes, des clusters, des bases de données, des sites réseau ou des services.

### Choisir qui en est informé

Choisissez les pages de statut sous **Afficher l'événement sur ces pages de statut**. **Notifications aux abonnés**, replié, indique en une ligne quand l'événement s'y affiche, et qui est prévenu et quand ; ouvrez-le pour choisir **À une date et une heure précises** sous **Publier sur les pages de statut**, ou pour modifier **Lorsque l'événement est planifié**, **Lorsque l'événement commence**, **Lorsque l'événement se termine** ou **Rappels avant l'événement**. La ligne suit les pages de statut sélectionnées : si aucune n'est sélectionnée, si aucune d'elles n'affiche d'événements de maintenance, ou si celles qui en affichent n'envoient rien à leurs abonnés, elle le dit au lieu de dire qui est informé.

### Le créer

Cliquez sur **Suivant** pour voir la vérification, relisez-la, puis cliquez sur **Créer un événement de maintenance**. La page de l'événement s'ouvre.
:::

Rien n'est envoyé tant que vous ne choisissez pas de page de statut : un événement affiché sur aucune page de statut ne prévient aucun abonné. Contrairement à un incident, un événement n'atteint jamais de lui-même les pages de statut qui répertorient ses moniteurs : sans sélection, le champ indique « Affiché sur aucune page de statut », et la vérification avertit « Cet événement n'apparaîtra sur aucune page de statut. » avec les pages suggérées à un clic.

## Les champs du formulaire

| Champ                                | Étape              | Valeur de départ                | Ce qu'il fait                                                                    |
| ------------------------------------ | ------------------ | ------------------------------- | -------------------------------------------------------------------------------- |
| **Titre**                            | **Détails de la maintenance**      | Vide, et obligatoire            | Nomme l'événement partout, sur vos pages de statut aussi.                        |
| **Description**                      | **Détails de la maintenance**      | Vide                            | Explique les travaux à vos clients, en Markdown.                                 |
| **Commence le**                      | **Détails de la maintenance**      | La prochaine heure pleine       | Quand l'événement commence, tout seul.                                           |
| **Se termine le**                    | **Détails de la maintenance**      | Une heure après **Commence le** | Quand l'événement se termine, tout seul. Il doit venir après **Commence le**.    |
| **Propriétaires**                    | **Détails de la maintenance**      | Personne                        | Les personnes et équipes à qui appartient l'événement et qui en sont informées. |
| **Étiquettes**                       | **Détails de la maintenance**      | Aucune                          | Des étiquettes que les règles et les filtres peuvent cibler.                     |
| **Moniteurs**                        | **Ressources affectées** | Aucun                     | Les moniteurs qui ne sont pas vérifiés pendant que l'événement est en cours.     |
| **Changer le statut du moniteur en** | **Ressources affectées** | Aucun changement          | Le statut que ces moniteurs affichent pendant l'événement, et que leur disponibilité compte. Si aucun n'est choisi, ils gardent leur statut et leur disponibilité exclut ce temps. Demandé dès qu'un moniteur est choisi. |
| **Autres ressources affectées**      | **Ressources affectées** | Aucune                    | Hôtes, clusters, bases de données, sites réseau, services et plus.               |
| **Afficher l'événement sur ces pages de statut** | **Ressources affectées** | Aucune    | Les seules pages de statut qui peuvent afficher l'événement ou prévenir leurs abonnés. |
| **Notifications aux abonnés**        | **Ressources affectées** | Publié immédiatement, les trois moments activés, aucun rappel | Quand l'événement s'affiche sur ces pages, et quand leurs abonnés sont prévenus. |

Deux choses remplissent le formulaire pour vous en cours de route :

- **Ressources liées.** Quand vous choisissez un moniteur, les hôtes, clusters, services et autres ressources auxquels il est lié sont ajoutés sous **Autres ressources affectées**, et une ligne sous le champ les nomme. Retirez ceux dont vous ne voulez pas. Les ressources cloud sont ajoutées aussi : tant que l'événement est en cours, leurs moniteurs n'ouvrent ni incident ni alerte.
- **Pages de statut suggérées.** Sous **Afficher l'événement sur ces pages de statut**, les pages qui affichent vos moniteurs sont suggérées : cliquez sur le nom d'une page pour l'ajouter, ou sur **Tout ajouter**. Rien n'est choisi pour vous. Voir [Événements de maintenance](/docs/status-pages/subscribers#événements-de-maintenance).

## Partir d'une ressource ou d'un modèle

Dans l'onglet **Maintenance planifiée** d'un hôte, d'un cluster Kubernetes, Proxmox, Ceph ou Docker Swarm, d'un hôte Docker ou Podman, d'un vCenter, d'un pool XCP-ng, d'un cloud OpenStack, d'une baie de stockage, d'une flotte IoT, d'une base de données, d'une ressource cloud, d'un service ou d'un site réseau, **Créer un événement de maintenance** ouvre le même formulaire avec cette ressource déjà choisie sous **Autres ressources affectées**, et l'onglet liste les événements qui l'affectent. L'onglet d'un élément d'inventaire choisit la ressource liée vers laquelle pointe l'élément — un service, un hôte, un cluster Kubernetes, Proxmox, Ceph ou Docker Swarm, un hôte Docker ou Podman, un vCenter, un pool XCP-ng, un cloud OpenStack, une baie de stockage, une base de données ou une ressource cloud.

**Créer à partir d'un modèle**, à côté du bouton de création, vous demande de **Sélectionner le modèle de maintenance planifiée**, puis ouvre le formulaire rempli à partir du modèle. Voir [Modèles et événements récurrents](/docs/scheduled-maintenance/templates).

## Ce qui se passe à la création

Au moment où vous cliquez sur **Créer un événement de maintenance**, OneUptime enchaîne ces étapes, dans cet ordre :

1. **Il reçoit un numéro et un état.** Le numéro vient d'un compteur par projet, affiché avec votre préfixe (`SM-42`). L'événement commence dans votre état planifié, quel que soit l'état indiqué par une requête.
2. **Sa chronologie d'état commence.** La première ligne de sa **Chronologie d'état** est votre état planifié.
3. **Les propriétaires et étiquettes sont ajoutés** : ceux que vous avez choisis, puis ceux des règles de propriétaire et d'étiquettes qui correspondent.
4. **Vos outils de chat en sont informés.** Les règles Slack et Microsoft Teams sous **Espace de travail** le publient dans leurs canaux, et une règle peut créer un canal pour l'événement. Son fil d'activité enregistre sa création. Les règles voient les propriétaires et les étiquettes avec lesquels l'événement a été créé, si bien qu'une règle qui porte sur le propriétaire ou les étiquettes d'un événement le publie aussi. Tout ce qui a été dit sur l'événement entre-temps, comme les propriétaires tout juste ajoutés, le suit dans ces canaux.
5. **Les règles de runbook démarrent** les runbooks qui correspondent à l'événement.
6. **Les rappels sont planifiés**, quand une règle de rappel correspond, pour ses propriétaires.

Dans la minute qui suit sa publication, immédiate sauf si vous avez choisi un **Publier le**, les abonnés de ses pages de statut sont prévenus qu'il est planifié, sauf si vous avez désactivé **Lorsque l'événement est planifié**. Le déclencheur de flux de travail **À la création : Événement de maintenance** démarre tout flux de travail construit dessus, et ses propriétaires en sont informés s'ils ont activé cette notification : voir [Paramètres de notification](/docs/notifications/notification-settings).

## Publier plus tard

Planifiez le travail aussi tôt que vous le souhaitez, et gardez-le au sein de votre équipe jusqu'à ce que vos clients doivent en être informés. Choisissez **À une date et une heure précises** sous **Publier sur les pages de statut**, dans le formulaire ou à l'étape **Pages de statut** de **Modifier** sur l'événement, et un **Publier le** avant **Commence le**. Jusque-là, l'événement ne figure sur aucune de ses pages de statut : ni dans leurs listes, ni dans leur historique de disponibilité, ni dans leurs flux RSS et Atom, ni dans leur calendrier de maintenance, ni dans leur API, ni à son propre lien. À ce moment-là, il s'affiche comme à venir, et ses abonnés sont prévenus une fois qu'il est planifié.

| Quand                    | Ce qui se passe                                                  | Sur vos pages de statut |
| ------------------------ | ---------------------------------------------------------------- | ----------------------- |
| À sa création            | Vous choisissez un **Publier le** avant son **Commence le**      | Non affiché             |
| Son **Publier le**       | Il est publié, et ses abonnés sont prévenus qu'il est planifié   | À venir                 |
| Son **Commence le**      | Il commence, comme tout événement                                | En cours                |
| Son **Se termine le**    | Il se termine                                                    | Passé                   |

- **D'ici là, les abonnés n'en savent rien.** Les rappels avant l'événement, les changements d'état et les notes publiques ne leur sont pas envoyés tant que l'événement attend.
- **Sa page le dit.** Son en-tête indique **Pas encore sur les pages de statut**, avec l'heure à partir de laquelle il s'affiche, et **Publier maintenant** le publie aussitôt, après confirmation. Quand aucune de ses pages de statut n'affiche les événements de maintenance, l'en-tête le dit à la place de l'heure. Ses **Paramètres** disent la même chose, et la liste des événements affiche l'heure sous ses pages de statut.
- **Le modifier, ou le publier tout de suite.** Déplacez le **Publier le** à l'étape **Pages de statut** de **Modifier**, ou choisissez **Immédiatement**. Désactivez **Visible sur la page de statut** dans ses **Paramètres** pour le garder hors de ses pages de statut quelle que soit l'heure.
- **Ce que font ses pages de statut.** À la même étape, une note sous les pages de statut indique quand les pages choisies ne montreront l'événement à personne ou ne préviendront personne, et pourquoi, et une note sous **Rappels avant l'événement** indique quels rappels ne sont pas envoyés. La carte **Détails de la maintenance** le dit sous **Affiché sur les pages de statut** quand aucune d'elles n'affiche les événements de maintenance.

## Modifier un événement ensuite

Tout ce que contient le formulaire peut être modifié sur les pages de l'événement, sauf les trois moments des abonnés, fixés une fois pour toutes à la création de l'événement.

| Pour modifier                               | Allez dans                                                                     |
| ------------------------------------------- | ------------------------------------------------------------------------------ |
| Le titre, la fenêtre ou les étiquettes      | **Modifier** sur la carte **Détails de la maintenance** de sa **Vue d'ensemble**, étape **Détails de la maintenance** |
| Les pages de statut, quand il est publié, ou les rappels | Le même **Modifier**, étape **Pages de statut**                     |
| Les moniteurs, leur statut ou les autres ressources | **Modifier** sur la carte **Ressources affectées**                       |
| La description                              | **Description** dans son menu latéral                                          |
| Les propriétaires                           | **Propriétaires** dans son menu latéral                                        |

**Changer le statut du moniteur en** peut être modifié jusqu'au début de l'événement. Ensuite, la carte l'affiche en lecture seule, car les moniteurs sont déjà dans ce statut. Une modification ajoute au **Fil d'activité de la maintenance planifiée** une entrée qui nomme ce qu'elle a changé ; enregistrer sans rien changer n'en ajoute aucune.

## Publier des notes pendant les travaux

- Les **Notes publiques** sont des mises à jour pour vos clients : elles s'affichent sur les pages de statut de l'événement, et chacune peut prévenir leurs abonnés avec **Notifier les abonnés à la page de statut**.
- Les **Notes privées** ne peuvent être lues que par les personnes qui peuvent voir l'événement.

Rédigez-en une sur la page **Notes publiques** ou **Notes privées** de l'événement, ou depuis le menu **Actions** du **Fil d'activité de la maintenance planifiée** avec **Ajouter une note publique** ou **Ajouter une note privée**. Le même menu lance un runbook avec **Exécuter le runbook**. Un modèle de note remplit un texte que votre équipe écrit souvent : voir [Règles et paramètres de la maintenance](/docs/scheduled-maintenance/settings#modèles-de-notes).

## Créer des événements par le code

Le modèle d'événement a une API standard, donc `POST /api/scheduled-maintenance` crée un événement. Authentifiez-vous avec une clé API de **Paramètres du projet → Avancé → Clés API**, envoyée dans l'en-tête `apikey` ; la clé désigne le projet.

```bash
curl -X POST https://oneuptime.com/api/scheduled-maintenance \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "title": "Database upgrade",
      "description": "Writes pause for a few minutes while the primary restarts.",
      "startsAt": "2030-06-01T02:00:00Z",
      "endsAt": "2030-06-01T04:00:00Z"
    }
  }'
```

| Champ                                                 | Remarques                                                                                 |
| ----------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| `title`, `startsAt`, `endsAt`                          | Obligatoires, comme dans le formulaire.                                                   |
| `monitors`, `statusPages`, `labels`                   | Les moniteurs, pages de statut et étiquettes de l'événement, tous du projet de la clé API. |
| `changeMonitorStatusToId`                             | Le statut que prennent ses moniteurs quand il commence.                                   |
| `currentScheduledMaintenanceStateId`                  | Ignoré : chaque événement commence dans votre état planifié.                              |
| `shouldStatusPageSubscribersBeNotifiedOnEventCreated` | L'interrupteur **Lorsque l'événement est planifié**. Les deux autres moments ont leurs propres champs. |
| `publishOnStatusPageAt`                               | Quand l'événement est publié sur ses pages de statut et que ses abonnés sont prévenus qu'il est planifié. Omis, immédiatement. |

Le même événement en code est la ressource Terraform `oneuptime_scheduled_maintenance_event` : voir [Exemples](/docs/terraform/examples#maintenance-planifiée). Un flux de travail en crée un avec son étape **Créer : Événement de maintenance (un seul)**, et `/oneuptime maintenance` ouvre le formulaire dans Slack : voir [Slack](/docs/workspace-connections/slack#créer-des-incidents-et-des-maintenances-depuis-slack).

## Dépannage

:::details Se termine le doit venir après Commence le
La fenêtre doit être dans l'ordre : l'événement se termine après avoir commencé. Déplacez d'abord **Commence le**, puisque **Se termine le** le suit, puis réglez **Se termine le**.
:::

:::details Changer le statut du moniteur en manque dans le formulaire
Ce champ n'est demandé qu'une fois que l'événement a un moniteur. Choisissez-en un sous **Moniteurs**, et il apparaît juste en dessous.
:::

:::details Changer le statut du moniteur en ne peut plus être modifié
L'événement a commencé, et ses moniteurs sont déjà dans ce statut. Le statut s'applique du début de l'événement jusqu'à sa fin.
:::

:::details Publier le doit être avant Commence le
Un événement est publié pour que vos clients apprennent le travail avant qu'il ne commence. Choisissez un **Publier le** avant **Commence le**, ou **Immédiatement**.
:::

## Prochaines étapes

:::cards
- [États de la maintenance](/docs/scheduled-maintenance/states): Ce qui démarre et termine un événement, et comment le faire avancer à la main.
- [Modèles et événements récurrents](/docs/scheduled-maintenance/templates): Enregistrer les réponses du formulaire pour la prochaine fois.
- [Abonnés et annonces](/docs/status-pages/subscribers#événements-de-maintenance): Exactement qui est prévenu, et quand.
- [Règles et paramètres de la maintenance](/docs/scheduled-maintenance/settings): Ajouter propriétaires, étiquettes et rappels automatiquement.
:::
