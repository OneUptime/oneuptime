# Paramètres de notification

Les paramètres de notification décident quelles nouvelles vous parviennent sur les éléments dont vous êtes propriétaire, comme un incident, un moniteur ou une page de statut, et sur vos propres permanences d'astreinte, et par quels canaux. Ils ne vous alertent jamais : alerter est le rôle de vos règles d'astreinte. Vous les réglez dans **Paramètres utilisateur → Paramètres de notification**, avec un interrupteur par événement et par canal.

:::cards
- [Fonctionnement des paramètres](#fonctionnement-des-paramètres): Un interrupteur par événement et par canal, envoyé à chaque méthode vérifiée.
- [Changer un paramètre](#changer-un-paramètre): Trois clics, enregistrés aussitôt.
- [Ce qui est activé pour un nouveau membre](#ce-qui-est-activé-pour-un-nouveau-membre): Les valeurs par défaut, onglet par onglet.
- [Moins d'e-mails](#moins-de-mails): Regrouper les rafales, ou laisser tomber les e-mails de routine.
:::

## Fonctionnement des paramètres

```mermaid title="Une nouvelle sur un élément qui vous appartient, et où elle va"
flowchart TB
    event["Une nouvelle, comme<br/>une note sur votre<br/>incident"] --> setting["Votre paramètre<br/>pour cet événement"]
    setting -->|"e-mail activé"| emails["Chaque adresse<br/>e-mail vérifiée"]
    setting -->|"tout désactivé"| nothing["Rien n'est envoyé"]
```

- Chaque ligne est un événement, et chaque colonne un canal : E-mail, SMS, Appel, Push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost et Webhook. Slack, Microsoft Teams et Mattermost ne sont des colonnes que si le projet les a connectés. Un canal que vous n'avez pas encore configuré n'est pas une colonne : il est listé sous **Canaux pas encore configurés**, au-dessus des onglets, comme un lien pour le configurer.
- WhatsApp ne distribue que des messages approuvés par Meta, et OneUptime en a pour les nouvelles concernant les incidents, les alertes, les épisodes, les moniteurs, les sondes, les agents IA, les pages de statut, les événements de maintenance et la plupart des permanences. Les autres nouvelles, comme le statut d'un SLO, un appel manqué, un cas de sécurité ou le fait de devenir propriétaire d'un service, n'ont pas d'interrupteur WhatsApp, et leur carte indique que WhatsApp n'est pas disponible. Elles vous parviennent par vos autres canaux.
- Un canal activé envoie à chaque méthode vérifiée que vous avez dessus dans ce projet, pas à une seule.
- Un canal activé sans méthode vérifiée derrière lui n'envoie rien. Sa colonne affiche **Configurer** sous son nom, et ses interrupteurs ne peuvent qu'être désactivés. **Your setup checklist** le signale aussi, sous **Staying informed**.
- Une nouvelle va aux propriétaires de l'élément : les personnes nommées comme propriétaires, et les membres de ses équipes propriétaires. Quand un élément n'a pas de propriétaire, elle va plutôt aux Propriétaires du projet. Quelqu'un que l'appel d'astreinte d'un nouvel incident, d'une nouvelle alerte ou d'un nouvel épisode a déjà atteint n'est pas notifié à nouveau de sa création. Un événement indiquant que vous avez été ajouté comme propriétaire ne va qu'à la personne ajoutée. Si OneUptime s'arrête pendant qu'il envoie une nouvelle aux propriétaires d'un élément, les personnes qu'il n'avait pas encore atteintes la reçoivent quand OneUptime revient, quelques minutes plus tard, et personne ne la reçoit deux fois. Le fil d'un incident, d'une alerte, d'un épisode ou d'un événement de maintenance nomme, sous **Afficher les propriétaires**, les propriétaires qu'une nouvelle a atteints et ceux qu'elle n'a pas atteints, avec la raison, par exemple que la nouvelle est désactivée dans leurs paramètres.
- Les dossiers de sécurité n'ont pas de propriétaire. Un nouveau dossier va à toutes les personnes qui peuvent voir les dossiers du projet, à partir de la priorité que chacune choisit, et un dossier attribué aux personnes à qui il est attribué. Voir [Dossiers de sécurité](/docs/telemetry/security-cases#notifications).
- Chaque e-mail aux propriétaires se termine par un lien "Manage notification preferences" qui ramène à cette page.

## Changer un paramètre

:::steps
### Ouvrir vos paramètres

Allez dans **Paramètres utilisateur → Paramètres de notification**. Les onglets sont **Incidents**, **Alertes**, **Surveillance**, **Pages de statut**, **Maintenance planifiée**, **Astreinte** et **Sécurité**.

### Trouver l'événement

Chaque onglet contient une ou plusieurs cartes, comme **Épisodes d'incident** dans l'onglet **Incidents**. Chaque ligne est un événement, avec une phrase qui dit quand il est envoyé. Au-dessus des cartes, l'onglet indique de combien de ses événements vous êtes averti, et par quels canaux.

### Cliquer sur un canal

Cliquez sur l'interrupteur d'un canal pour l'activer, et de nouveau pour le désactiver. La première ligne d'une carte, **Tous les événements**, active ou désactive un canal pour chaque événement de la carte. Chaque changement est enregistré aussitôt, et la carte affiche **Enregistré**.
:::

## Ce qui est activé pour un nouveau membre

Quand vous rejoignez un projet, ces événements sont activés, par e-mail. Tout le reste démarre désactivé, et n'envoie rien tant que vous n'activez pas un canal.

| Onglet | Activés par e-mail | Désactivés tant que vous ne les activez pas |
| --- | --- | --- |
| **Incidents** | **Incident créé**, **État de l'incident modifié**, **Rappel d'incident**, **SLA d'incident non respecté**, **Épisode d'incident créé**, **État de l'épisode d'incident modifié**, **Incident ajouté à l'épisode d'incident**, et aussi par push : **Mentionné dans un post-mortem** | **Note d'incident publiée**, **Ajouté comme propriétaire de l'incident**, **Affecté à un incident**, **Note d'épisode d'incident publiée**, **Ajouté comme propriétaire de l'épisode d'incident** |
| **Alertes** | **Alerte créée**, **État de l'alerte modifié**, **Rappel d'alerte**, **Épisode d'alerte créé**, **État de l'épisode d'alerte modifié**, **Alerte ajoutée à l'épisode d'alerte** | **Note d'alerte publiée**, **Ajouté comme propriétaire de l'alerte**, **Note d'épisode d'alerte publiée**, **Ajouté comme propriétaire de l'épisode d'alerte** |
| **Surveillance** | **Statut de la sonde modifié pour votre moniteur**, **Le moniteur n'a aucune sonde active**, **Statut du SLO modifié**, **Ajouté comme propriétaire du SLO**, **Exception qui m'est attribuée**, **Statut de la sonde modifié**, **Sonde en retard d'une version majeure**, **Ajouté comme propriétaire de la sonde**, **Ajouté comme propriétaire de la table**, **Ajouté comme propriétaire du pipeline**, **Ajouté comme propriétaire d'un service ou d'une infrastructure**, **Un budget cloud franchit un seuil**, **Ajouté comme propriétaire du tableau de bord**, **Ajouté comme propriétaire du flux de travail**, **Flux de travail en échec**, **Ajouté comme propriétaire du runbook**, **Ajouté comme propriétaire du groupe de moniteurs**, **Ajouté comme propriétaire de l'agent Runbook**, **Statut de l'agent Runbook modifié**, **Jeton d'API XCP-ng sur le point d'expirer** | **Moniteur créé**, **Statut du moniteur modifié**, **Ajouté comme propriétaire du moniteur**, **Statut de l'agent IA modifié**, **Ajouté comme propriétaire de l'agent IA**, **Rapport de coûts cloud** |
| **Pages de statut** | **Ma note publique approuvée ou rejetée**, et aussi par push : **Note publique en attente de mon approbation** | **Page de statut créée**, **Annonce de page de statut publiée**, **Ajouté comme propriétaire de la page de statut** |
| **Maintenance planifiée** | **Rappel de maintenance** | **Événement de maintenance créé**, **État de la maintenance modifié**, **Note de maintenance publiée**, **Ajouté comme propriétaire de la maintenance** |
| **Astreinte** | **Vous prenez l'astreinte**, **Vous êtes le prochain d'astreinte**, **Vous quittez l'astreinte**, **Ajouté à la politique d'astreinte**, **Retiré de la politique d'astreinte**, **Appel manqué**, **Ajouté comme propriétaire de la politique d'astreinte**, **Ajouté comme propriétaire du planning d'astreinte**, **Ajouté comme propriétaire de la politique d'appels entrants**, et aussi par push : **Avant le début de ma permanence d'astreinte**, **Ma prochaine permanence d'astreinte est réattribuée** | Aucun |
| **Sécurité** | **Ajouté comme propriétaire du magasin de données**, et aussi par push : **Nouveau dossier de sécurité** (dossiers de priorité Élevé et Critique), **Dossier de sécurité qui m'est attribué**, **Étape de playbook en attente de mon approbation**, **Objectif de réponse d'un dossier de sécurité**, **Tâche d'un dossier de sécurité qui m'est attribuée**, **Étape d'un dossier de sécurité qui ne tient plus**, **OneUptime AI a confié un dossier de sécurité à des personnes**, **Une chasse a trouvé des événements de sécurité** | Aucun |

> [!IMPORTANT]
> **Statut du moniteur modifié** démarre désactivé. Pour savoir quand un moniteur dont vous êtes propriétaire tombe ou revient, activez-le dans l'onglet **Surveillance**.

**Ajouté comme propriétaire d'un service ou d'une infrastructure**, dans la carte **Services et infrastructure**, est un seul interrupteur pour chaque service, application RUM, base de données, file d'attente, hôte, cluster, ressource cloud et autre élément d'infrastructure dont vous devenez propriétaire. Le message dit duquel il s'agit.

**Ajouté comme propriétaire du groupe de moniteurs**, dans la carte **Moniteurs**, et **Ajouté comme propriétaire de l'agent Runbook**, dans la carte **Tableaux de bord et automatisation**, vous préviennent quand quelqu'un vous ajoute comme propriétaire d'un groupe de moniteurs ou d'un agent Runbook.

**Statut de l'agent Runbook modifié**, dans la carte **Tableaux de bord et automatisation**, vous prévient une fois quand un agent Runbook dont vous êtes propriétaire passe hors ligne, après 5 minutes sans heartbeat, et une fois quand il revient. Un agent Runbook qui ne cesse de décrocher puis de revenir vous prévient une fois, pas à chaque fois. Un agent Runbook sans propriétaire prévient les Propriétaires du projet. Après une panne de OneUptime lui-même, les agents Runbook disposent de 5 minutes pour se reconnecter avant qu'aucun ne soit signalé hors ligne.

**Flux de travail en échec**, dans la carte **Tableaux de bord et automatisation**, vous prévient une fois quand un flux de travail dont vous êtes propriétaire commence à échouer, et une fois quand il fonctionne de nouveau. Un flux de travail qui échoue de temps en temps vous prévient une fois, pas à chaque fois. Un flux de travail sans propriétaire prévient les Propriétaires du projet. Voir [Être prévenu quand un flux de travail échoue](/docs/workflows/runs-and-logs#être-prévenu-quand-un-flux-de-travail-échoue).

**Sonde en retard d'une version majeure**, dans la carte **Sondes**, vous prévient une fois quand une sonde personnalisée dont vous êtes propriétaire prend une version majeure de retard ou plus sur OneUptime, avec ce qui lui manque jusqu'à sa mise à jour. Une sonde sans propriétaire prévient les Propriétaires du projet.

## Vos permanences

L'onglet **Astreinte** parle de vous, et des éléments d'astreinte dont vous êtes propriétaire :

- **Vous prenez l'astreinte**, **Vous êtes le prochain d'astreinte** et **Vous quittez l'astreinte** suivent vos tours dans les plannings d'astreinte dont vous faites partie. Sur une couche avec des heures actives, ils suivent le tour, pas chacune de ses plages : vous prenez l'astreinte à l'ouverture de sa première plage, et la quittez à la fermeture de la dernière. Pour être prévenu avant chaque plage, utilisez **Avant le début de ma permanence d'astreinte**.
- **Ajouté à la politique d'astreinte** et **Retiré de la politique d'astreinte** vous disent quand une politique d'astreinte commence ou cesse de vous alerter : quand une de ses règles d'escalade vous nomme ou cesse de vous nommer, quand vous rejoignez le projet, et quand vous rejoignez ou quittez une équipe qu'une de ses règles nomme. Rejoindre ou quitter vous le dit une fois par politique, avec chacune de ses règles qui a changé. Être retiré d'une règle ou quitter une équipe ne vous le dit que si, deux minutes plus tard, plus rien d'autre dans cette politique ne vous alerte. Si l'on vous déplace vers une autre règle ou une autre équipe, vous n'entendez donc parler que de la nouvelle. Rien n'est envoyé avant que vous rejoigniez un projet, ni quand vous en êtes retiré.
- **Avant le début de ma permanence d'astreinte** envoie des rappels avant vos permanences (1 jour avant par défaut), aux moments que vous choisissez juste en dessous ou dans **Paramètres utilisateur → Profil et calendrier → Flux de calendrier**, et **Ma prochaine permanence d'astreinte est réattribuée** vous dit quand quelqu'un d'autre couvre une permanence dont vous aviez reçu un rappel. Voir [Flux de calendrier](/docs/on-call/calendar-feeds#rappels-et-avis-de-réaffectation).
- **Appel manqué**, dans la carte **Politiques d'appels entrants**, dit aux propriétaires d'une politique d'appels entrants qu'un appelant n'a joint personne. Voir [Politique d'appels entrants](/docs/on-call/incoming-call-policy#appels-manqués).
- **Ajouté comme propriétaire de la politique d'astreinte**, **Ajouté comme propriétaire du planning d'astreinte** et **Ajouté comme propriétaire de la politique d'appels entrants** vous disent quand vous devenez propriétaire de l'un d'eux, par une règle de propriétaires ou par une personne sur sa page Propriétaires.

## Dossiers de sécurité

L'onglet **Sécurité** parle des dossiers de sécurité que vous pouvez voir :

- **Nouveau dossier de sécurité** a une priorité sous son nom : la priorité minimale des dossiers qui vous sont notifiés. Elle vaut **Élevé et au-dessus**, sauf si vous choisissez **Critique uniquement**, **Moyen et au-dessus**, **Faible et au-dessus** ou **Tous les dossiers**.
- **Dossier de sécurité qui m'est attribué** suit les dossiers qui vous sont attribués, à vous ou aux équipes dont vous faites partie.
- **Étape de playbook en attente de mon approbation** vous demande d'approuver ou de rejeter une étape de playbook sur un dossier où vous pouvez donner votre approbation.

Voir [Dossiers de sécurité](/docs/telemetry/security-cases#notifications).

## Approbation des notes publiques

La carte **Approbation des notes publiques**, sur l'onglet **Pages de statut**, concerne les notes publiques qui attendent une approbation avant d'être publiées, dans un projet qui l'exige :

- **Note publique en attente de mon approbation** vous indique qu'une note publique, ou sa modification, attend une étape que vous approuvez, nommément ou par une équipe. On ne vous demande rien sur une note que vous avez envoyée, ni sur une étape qui suit une étape que vous avez approuvée. Vous êtes sollicité une fois pour chaque étape : quand la note l'atteint, ou quand vous devenez l'un de ses approbateurs pendant que la note attend, parce que les étapes d'approbation ont changé ou que vous avez rejoint une équipe qu'une étape nomme. Elle est activée au départ par e-mail et par push, et **Récapitulatif par e-mail** ne la retient jamais : les clients pour qui la note est écrite l'attendent.
- **Ma note publique approuvée ou rejetée** vous indique qu'une note que vous avez envoyée pour approbation a été approuvée et publiée, ou rejetée, avec la raison. Elle est activée au départ par e-mail.

Voir [Approbation des notes publiques](/docs/incidents/notes-owners-and-feed#approbation-des-notes-publiques).

## Moins d'e-mails

Ces interrupteurs décident quelles nouvelles vous parviennent, pas combien d'e-mails elles représentent. **Paramètres utilisateur → Préférences e-mail** a deux cartes pour cela, toutes deux pour vous seul, dans ce projet :

- **Récapitulatif par e-mail** regroupe une rafale de nouvelles en un seul e-mail : les premières arrivent toujours une par une, et le reste ensemble quelques minutes plus tard.
- **Moins d'e-mails de routine** désactive, avec **Reduce routine emails**, les e-mails sur les notes, les nouveaux propriétaires, les nouveaux moniteurs et pages de statut, les ajouts aux épisodes et les changements de politique d'astreinte.

Voir [Regroupement des notifications](/docs/emails/notification-rollup).

## Dépannage

:::details Un interrupteur est activé, mais rien n'arrive
Vérifiez que vous avez une méthode vérifiée sur ce canal dans **Paramètres utilisateur → Méthodes de notification**. Pour les SMS, les appels, WhatsApp et Telegram, le projet doit aussi avoir activé le canal.
:::

:::details Il n'y a pas d'interrupteur WhatsApp pour une nouvelle
WhatsApp ne distribue que des messages approuvés par Meta, et OneUptime n'en a pas pour cette nouvelle : sa carte indique donc que WhatsApp n'est pas disponible. Choisissez un autre canal pour elle, comme les SMS ou Push.
:::

:::details Je suis propriétaire d'un moniteur, mais je ne sais jamais quand il tombe
**Statut du moniteur modifié** démarre désactivé. Activez-y un canal, dans l'onglet **Surveillance**.
:::

:::details Je reçois encore des e-mails après avoir tout désactivé
Les alertes suivent vos règles d'astreinte, pas ces interrupteurs, et les e-mails de connexion, de sécurité et de facturation ne sont pas des nouvelles sur des éléments. Chaque projet a ses propres paramètres, vérifiez donc le projet d'où vient l'e-mail. Voir [Comment me joindre](/docs/notifications/on-call-rules).
:::

## Étapes suivantes

:::cards
- [Méthodes de notification](/docs/notifications/notification-methods): Ajoutez les méthodes auxquelles vos paramètres envoient.
- [Comment me joindre](/docs/notifications/on-call-rules): Décidez comment une alerte vous parvient.
- [Regroupement des notifications](/docs/emails/notification-rollup): Moins d'e-mails, mais plus complets, pendant une rafale.
- [Comment OneUptime vous joint](/docs/notifications/index): Comment les méthodes, les règles et les paramètres s'articulent.
:::
