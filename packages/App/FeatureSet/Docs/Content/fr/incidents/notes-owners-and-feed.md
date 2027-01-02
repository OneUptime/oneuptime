# Notes, propriétaires et fil d'incident

Chaque incident accumule une trace écrite pendant que vous le traitez : des mises à jour pour vos clients, des notes de travail pour votre équipe, et un fil d'activité de tout ce qui s'est passé. Cette page couvre la rédaction des notes publiques et privées, qui chacune atteint, le fil d'activité de l'incident, et les propriétaires informés de chaque changement.

:::cards
- [Publier une note publique](#publier-une-note-publique): Dites aux clients ce que vous savez, sur la page de statut et par notification.
- [Quand les abonnés sont notifiés](#quand-une-note-publique-atteint-vraiment-les-abonnés): Les vérifications que passe une note publique, et son badge.
- [Le fil d'activité de l'incident](#le-fil-dactivité-de-lincident): La chronologie de tout ce qui s'est passé.
- [Propriétaires](#propriétaires): Qui est responsable, et ce qu'on leur dit.
:::

## Comment ça marche

Une partie de ce que vous écrivez est destinée à vos clients — la mise à jour publiée sur la page de statut à 02 h 14 pour dire que vous avez trouvé le mauvais déploiement. Le reste est destiné à votre équipe — la pile d'appels que quelqu'un a collée, le graphique qui a enfin pris sens, la décision de basculer. OneUptime sépare ces deux publics, et consigne les deux sur l'incident.

```mermaid title="Qui lit ce que vous écrivez sur un incident"
flowchart TB
    subgraph write["Ce que vous écrivez"]
        direction LR
        public["Note publique"]
        private["Note privée"]
    end
    public --> page["Page de<br/>statut et<br/>abonnés"]
    public --> owners["Propriétaires<br/>de l'incident"]
    private --> owners
    public --> feed["Fil d'activité<br/>de l'incident"]
    private --> feed
```

Les **Notes publiques** sont publiées sur votre page de statut et peuvent notifier les abonnés. Les **Notes privées** (le modèle `IncidentInternalNote`) restent dans le tableau de bord. Sous les deux se trouvent le **Fil d'activité de l'incident**, une chronologie en ajout seul qui consigne tout ce qui est arrivé à l'incident, et la liste des **Propriétaires**, qui décide qui est prévenu.

Tout cela est accessible depuis le menu latéral de l'incident : **Notes → Notes publiques**, **Notes → Notes privées** et **Équipe → Propriétaires**. Le fil d'activité se trouve sur la page **Vue d'ensemble** de l'incident.

## Notes publiques et notes privées

Les deux types de notes se ressemblent dans le tableau de bord et se comportent très différemment.

|                               | Note publique                                                       | Note privée                                                     |
| ----------------------------- | ------------------------------------------------------------------- | --------------------------------------------------------------- |
| Modèle                        | `IncidentPublicNote`                                                | `IncidentInternalNote`                                          |
| Affichée sur les pages de statut | Oui, dans la chronologie de l'incident                           | Jamais — rien dans l'application des pages de statut ne les lit |
| Heure de publication          | `postedAt`, que vous pouvez définir vous-même                       | Aucune : horodatée et triée par `createdAt`                     |
| Notifie les abonnés           | Quand **Notifier les abonnés à la page de statut** est cochée       | Jamais : elle n'a aucun champ d'abonné                          |
| Pièces jointes accessibles par | Les visiteurs de la page de statut, via une route de la page de statut | Uniquement l'API authentifiée du tableau de bord           |
| Notifie les propriétaires     | Oui                                                                 | Oui                                                             |

**Ce que « privée » veut vraiment dire.** Cela veut dire « non publiée sur la page de statut » — pas « réservée à un groupe de personnes plus restreint ». Les rôles intégrés qui peuvent lire un incident lisent les deux types de notes, si bien que quiconque peut lire l'incident peut généralement lire ses notes privées ; dans un rôle personnalisé, ce sont des autorisations distinctes, **Read Incident Status Page Note** et **Read Incident Internal Note**. Si vous devez restreindre qui peut voir un incident tout court, utilisez l'indicateur **Incident privé** (`isPrivate`) sur l'incident lui-même, qui masque l'incident sur toutes les pages de statut et le limite aux utilisateurs propriétaires de l'incident, aux membres de ses équipes propriétaires, et aux Administrateurs du projet et Propriétaires du projet. Un incident privé n'accepte aucune note publique : voir [Les incidents privés n'acceptent que des notes privées](#les-incidents-privés-nacceptent-que-des-notes-privées).

**Les propriétaires voient les deux.** La tâche de notification des propriétaires interroge les notes publiques et privées ensemble. Une note privée est privée vis-à-vis de vos abonnés, pas des personnes qui interviennent.

| Si vous voulez…                                                  | Choisissez        |
| ---------------------------------------------------------------- | ----------------- |
| Dire aux clients ce que vous savez et quand vous en saurez plus  | **Note publique** |
| Antidater une mise à jour déjà envoyée ailleurs                  | **Note publique** |
| Consigner une hypothèse, une commande exécutée ou une impasse    | **Note privée**   |
| Joindre un dump mémoire ou une capture d'un tableau de bord interne | **Note privée** |

## Publier une note publique

:::steps
### Ouvrir les notes publiques

Ouvrez l'incident et choisissez **Notes → Notes publiques** dans son menu latéral. L'éditeur au-dessus des notes dit qui lira la note avant que vous la publiiez : **Public · Visible on your status page**, ou **Public · No status page shows this incident yet** tant qu'aucune page de statut n'affiche l'incident.

### Rédiger la mise à jour

Rédigez la note en Markdown, ou partez de l'un de vos **Modèles** ou de **Rédiger avec l'IA**. Ajoutez des fichiers avec **Joindre** si les abonnés doivent les voir.

### Décider qui est prévenu

Laissez **Notifier les abonnés à la page de statut** cochée pour notifier les abonnés, ou décochez-la pour publier discrètement. **Seront notifiés**, en dessous, montre quelles pages de statut la note atteindra, et **Aperçu** montre l'e-mail qu'elles recevront.

### La publier

Cliquez sur **Publier la mise à jour**, ou appuyez sur Ctrl+Entrée (⌘+Entrée sur Mac). La note apparaît en haut de la liste, avec un badge qui suit sa notification.
:::

Le même éditeur s'ouvre en haut du fil d'activité de l'incident, sur la page **Vue d'ensemble** de l'incident (voir [Le fil d'activité de l'incident](#le-fil-dactivité-de-lincident)) ; une note s'écrit donc de la même façon depuis l'un ou l'autre endroit.

| Contrôle                                    | Rôle                                                                                                                                          |
| ------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| La note                                     | Le corps, en Markdown. Obligatoire.                                                                                                           |
| **Modèles**                                 | Insère l'un de vos modèles de notes dans la note, après ce que vous avez déjà tapé. Voir [Modèles de notes](#modèles-de-notes).                 |
| **Rédiger avec l'IA**                       | Rédige la note à partir de l'incident, pour que vous la modifiiez. Voir [Générer une note avec l'IA](#générer-une-note-avec-lia).            |
| **Joindre**                                 | Des fichiers partagés avec les abonnés sur la page de statut. Facultatif.                                                                     |
| **Publiée maintenant**                              | L'heure de publication qu'indique la note : le moment où vous la publiez, sauf si vous choisissez ici une heure antérieure, dans votre fuseau horaire actuel. |
| **Notifier les abonnés à la page de statut** | Case à cocher. Cochée par défaut, sauf si l'incident a été déclaré sans notifier les abonnés — elle démarre alors décochée. Décochez-la pour publier discrètement. |

**Une note commencée est conservée jusqu'à ce que vous la publiiez.** Pendant que vous écrivez, l'éditeur indique **Brouillon enregistré** : votre navigateur garde le texte de la note, son heure de publication et votre choix pour les abonnés, séparément pour chaque incident et chaque type de note. **Fermer** replie l'éditeur sans rien demander, et vous pouvez quitter la page ou fermer l'onglet, puis reprendre où vous en étiez, depuis le fil ou depuis la page des notes. Le brouillon disparaît quand vous le publiez, quand vous choisissez **Abandonner le brouillon**, quand vous vous déconnectez et, de lui-même, sept jours après votre dernière modification. Les fichiers ajoutés avec **Joindre** ne sont pas conservés : après un rechargement, ajoutez-les de nouveau.

**Les incidents discrets restent discrets.** Si un incident a été déclaré avec **Notifier les abonnés de la page de statut** désactivé (ou comme incident privé), ses abonnés n'en ont jamais été informés ; une note publique ne devrait donc pas être la première chose qu'ils apprennent. Sur un tel incident, la case démarre décochée, avec une ligne en dessous qui explique pourquoi. Vous pouvez toujours la cocher pour notifier les abonnés de cette note. Les notes publiées sans choix explicite suivent la même règle : les notes Slack et Microsoft Teams, les flux de travail, et les requêtes d'API qui omettent `shouldStatusPageSubscribersBeNotifiedOnNoteCreated`. Un `true` ou un `false` explicite est toujours conservé. Les notes publiques des [événements de maintenance](/docs/status-pages/subscribers#événements-de-maintenance) et des [épisodes d'incident](/docs/status-pages/subscribers#épisodes-dincident) suivent une règle semblable, selon que l'événement ou l'épisode lui-même a notifié les abonnés à sa création. Un incident ou un épisode privé n'accepte aucune note publique.

**Voir qui la note atteindra.** Tant que **Notifier les abonnés à la page de statut** est cochée, une ligne **Seront notifiés** en dessous liste les pages de statut que la note atteindra, avec un nombre d'abonnés « jusqu'à » par canal, ainsi que les pages qui listent les moniteurs de l'incident mais ne seront pas prévenues, avec la raison. Quand personne ne sera prévenu, elle n'affiche rien, sauf si la portée des pages de statut de l'incident en est la raison ; pourquoi personne ne sera prévenu (l'incident est masqué, aucune page de statut ne l'affiche, ou les pages qui l'affichent n'envoient rien) est dit par la ligne sous la case. Elle suit la portée des pages de statut de l'incident, si bien qu'une note sur un incident limité à deux pages de site indique qu'elle atteindra ces deux-là. Voir [Une page de statut par public](/docs/status-pages/one-status-page-per-audience).

**Voir ce qu'ils recevront.** À côté de la même case, **Aperçu** montre l'e-mail que recevront les abonnés de chacune de ces pages de statut pour la note que vous rédigez, ainsi que le modèle qu'il utilise et pourquoi. Le lien reste grisé tant que la note n'a pas de texte. **M'envoyer un test** envoie cet e-mail à l'adresse de votre propre compte, et à personne d'autre. Voir [Abonnés et annonces](/docs/status-pages/subscribers#prévisualiser-le-mail-avant-son-envoi).

> [!TIP]
> **L'heure de publication est le véritable horodatage de la note.** Les pages de statut trient et affichent les notes publiques par `postedAt`, pas selon le moment où vous les avez tapées — si vous rattrapez sur la page de statut une mise à jour envoyée il y a 40 minutes, choisissez **Publiée maintenant** et indiquez quand elle a réellement eu lieu. Si une note arrive par l'API (`/api/incident-public-note`) sans heure, OneUptime y met l'heure actuelle.

Chaque note montre qui l'a écrite, son heure de publication, le Markdown rendu avec ses pièces jointes et, dans son en-tête, où en est sa notification aux abonnés. **Rechercher dans les notes…** trouve les notes d'après ce qu'elles disent, et le fil peut se lire du plus récent au plus ancien ou l'inverse. Les liens vers d'autres sites et vers les pièces jointes s'ouvrent dans un nouvel onglet. Les lignes qui commencent par `>` s'affichent comme une citation ; commencez-la par une ligne à part, `> [!NOTE]`, `> [!TIP]` ou `> [!WARNING]`, pour l'afficher plutôt comme un encadré.

## Publier une note privée

**Notes → Notes privées** est volontairement plus sobre. C'est le même éditeur, qui indique **Privé · Lisible uniquement par les personnes qui peuvent voir cet incident**, avec la note, **Modèles**, **Rédiger avec l'IA** et **Joindre** pour des fichiers, que seules les personnes qui peuvent lire la note peuvent ouvrir. La ligne **Écrivez une note privée…**, en haut du fil d'activité de l'incident, l'ouvre sur place. Par l'API, les notes privées sont `/api/incident-internal-note`.

Pas d'heure de publication, pas de case pour les abonnés — la note est horodatée à sa création.

Les deux types de notes s'écrivent dans l'éditeur Markdown, qui imbrique les éléments de liste avec **Augmenter le retrait** et **Diminuer le retrait** — ou Tab et Maj+Tab — et conserve les listes, les liens et la mise en forme de ce que vous collez depuis Word, Google Docs ou une autre page OneUptime. Ctrl+Z reprend un retrait augmenté ou diminué, et en mode visuel les blocs et les collages que l'éditeur a insérés aussi, dans l'ordre de votre saisie. Un bloc de code copié depuis une note se recolle en bloc de code, et un mot copié depuis un bloc en code en ligne. Voir [Déclarer un incident](/docs/incidents/declaring-incidents#étape-1-détails-de-lincident).

## Les incidents privés n'acceptent que des notes privées

Un incident privé ne figure sur aucune page de statut et ne prévient aucun abonné (voir [Garder un incident hors de la page de statut](/docs/incidents/states-and-severities#garder-un-incident-hors-de-la-page-de-statut)) : une note publique sur lui n'atteindrait donc aucune des personnes pour qui elle a été écrite. OneUptime n'en propose pas :

- **Sa page des notes publiques** affiche « Cet incident est privé : aucune note publique ne peut y être ajoutée. Utilisez une note privée. » à la place de l'éditeur, avec un bouton **Ajouter une note privée** qui ouvre ses notes privées. Dans l'éditeur en haut de son fil, **Public** est verrouillé et dit la même chose.
- **Pour changer son état**, la boîte de dialogue replie une note privée sous **Ajouter une note privée** à la place de la note publique, et ne demande rien sur les abonnés. L'action groupée **Modifier l'état** ajoute sa note en note privée à chaque incident privé qu'elle déplace, et ne prévient personne à leur sujet.
- **Dans Slack et Microsoft Teams**, un 📣 ou 📢 sur un message de son canal enregistre le message en note privée, et la confirmation dit pourquoi.
- **Via l'API, les flux de travail et OneUptime AI**, une note publique sur lui est refusée avec la même phrase, et un changement d'état envoyé avec une note publique est refusé en bloc : l'état ne change donc pas. Les rappels de notes publiques d'une règle de SLA attendent qu'il redevienne public ; ses rappels privés sont publiés comme d'habitude.

Les notes publiques publiées avant que l'incident devienne privé restent. Vous pouvez toujours les lire, les modifier et les supprimer, mais rien ne propose d'en informer les abonnés. Rendez l'incident de nouveau public et activez **Visible sur la page de statut** : elles réapparaissent sur ses pages de statut, et de nouvelles notes publiques peuvent être ajoutées. Les épisodes d'incident fonctionnent de la même façon.

## Pièces jointes des notes

Les deux types de notes acceptent des pièces jointes via le bouton **Joindre** de l'éditeur, et les deux affichent sous le corps de la note une liste des pièces jointes avec un lien **Download attachment** par fichier.

Là où ils divergent, c'est sur qui peut récupérer le fichier :

- **Les pièces jointes des notes publiques** sont téléchargeables par les visiteurs de la page de statut via une route de la page de statut, avec la note elle-même.
- **Les pièces jointes des notes privées** ne sont accessibles que par l'API authentifiée du tableau de bord. Il n'existe aucune route de page de statut pour elles.

Les pièces jointes relèvent donc de la même décision public/privé que le texte de la note. Une image de chronologie destinée aux clients va dans une note publique ; un dump de configuration dans une note privée.

Les images suivent la même décision. Une image que vous collez ou déposez dans une note, ou que vous ajoutez avec **Importer une image**, est stockée dans le projet de l'incident et affichée dans la note, et qui peut la voir dépend de la note :

- **Dans une note privée** — ou dans une note publique avant sa publication — une image n'est montrée qu'aux membres du projet qui peuvent lire la note, ou un autre enregistrement qui montre l'image, connectés de la façon qu'exige le projet, et à la personne qui l'a ajoutée. Un membre dont le rôle ne lit que les moniteurs ne la voit pas, même avec son adresse. Toute autre personne qui ouvre son adresse ne voit rien, comme s'il n'y avait pas d'image.
- **Dans une note publique**, une image est montrée à tous ceux qui peuvent voir la note : sur la page de statut, et dans les e-mails que reçoivent ses abonnés. Une note publique est montrée avec son incident, jamais sans lui : tant que l'incident est masqué sur les pages de statut ou privé, les images de ses notes ne sont, elles aussi, montrées qu'aux membres du projet qui peuvent les lire.

Chaque fichier envoyé démarre privé, depuis le tableau de bord comme depuis l'API. Une image n'est visible par tout le monde que tant que quelque chose que montrent vos pages de statut la contient : une note publique tant que son incident, son épisode ou son événement de maintenance est affiché sur les pages de statut, une annonce à partir du moment où elle commence à s'afficher, la description de l'incident tant que l'incident est **Visible sur la page de statut** et non privé, son post-mortem une fois celui-ci publié là aussi, la description d'un épisode ou d'un événement de maintenance tant qu'il est affiché sur les pages de statut (jamais tant que l'épisode est privé), et les descriptions de vue d'ensemble, de groupe et de ressource propres à la page de statut. Quand cela cesse — l'incident est masqué ou rendu privé, l'image est retirée du texte, la note ou l'incident est supprimé — l'image redevient privée, sauf si autre chose que montrent vos pages de statut la contient encore. La description et le message de remerciement d'un formulaire montrent leurs images à tout le monde de la même façon, tant que le formulaire accepte des envois.

Une image privée suit ce que le membre peut lire, où qu'elle soit montrée : dans une note, une description, un modèle, un champ personnalisé ou les paramètres d'incident d'un moniteur, un membre la voit quand il peut lire l'un des enregistrements qui la montrent. Une image qu'aucun enregistrement ne montre plus — retirée du texte, ou dont la note ou l'incident a été supprimé — n'est montrée qu'à la personne qui l'a ajoutée : retirer une image, c'est donc la reprendre. La personne qui a ajouté une image la voit toujours, ce qui la garde affichée pendant qu'elle écrit, avant que la note soit enregistrée.

Lire une note par l'API, Terraform ou un flux de travail ne liste que les pièces jointes que le lecteur peut ouvrir : les fichiers du projet de la note, et les fichiers publics. Une pièce jointe qu'une note désigne dans un autre projet est omise de la liste, comme si la note ne l'avait pas.

## Générer une note avec l'IA

L'éditeur a un bouton **Rédiger avec l'IA**, sur les deux pages de notes et en haut du fil d'activité. Il envoie l'incident au [fournisseur LLM](/docs/ai/llm-provider) de votre projet et dépose le Markdown généré dans la note, où vous le modifiez avant de publier — rien n'est publié automatiquement.

| Boîte de dialogue                               | Ce qu'elle rédige                                                    | Modèles                                                           |
| ----------------------------------------------- | -------------------------------------------------------------------- | ----------------------------------------------------------------- |
| **Générer une note publique avec l'IA**         | Une note destinée aux clients, à partir d'une analyse des données de l'incident. | **Status Update**, **Resolution Notice**, **Maintenance Update** |
| **Générer une note privée avec l'IA**           | Une note technique interne.                                          | **Investigation Update**, **Technical Analysis**, **Shift Handoff** |

Derrière le bouton, le tableau de bord envoie une requête à `/incident/generate-note-from-ai/{incidentId}` avec le modèle choisi et un type de note `public` ou `internal`.

Ce qui est envoyé, c'est le texte de l'incident. Une image ou un fichier qui y est intégré — une capture d'écran collée dans la description, par exemple — est remplacé par une courte mention comme `[image omitted: PNG, 340 KB]`, et chaque champ de texte est coupé à 16 000 caractères, si bien qu'un seul gros collage n'évince jamais le reste. L'incident lui-même garde ses images.

## Modèles de notes

Si votre équipe écrit les trois mêmes mises à jour à chaque panne, enregistrez-les une fois. Le menu **Modèles** de l'éditeur les liste, sur les deux pages de notes et en haut du fil d'activité, et en choisir un l'insère dans la note.

Les modèles sont partagés entre notes publiques et privées : une seule liste de modèles sert les deux, et le même modèle peut être inséré dans l'un ou l'autre type de note.

Les variables d'un modèle — `{{incident.title}}`, `{{incident.state}}`, `{{incident.customFields.impact}}` et les autres listées sous [Modèles de notes](/docs/incidents/settings#modèles-de-notes) — sont remplies avec les valeurs actuelles de l'incident quand vous le choisissez, sur les pages de notes comme dans les boîtes de dialogue **Prendre en compte** et **Résoudre**. Ce que vous aviez déjà tapé n'est jamais modifié, et une variable sans valeur reste telle qu'elle est écrite.

> [!IMPORTANT]
> Relisez la note remplie avant d'en publier une publique : `{{incident.affectedStatusPages}}` nomme chaque page de statut que l'incident atteint, et les abonnés de toutes ces pages la lisent.

Vous les gérez dans **Incidents → Paramètres → Modèles et notes → Modèles de notes** — la carte s'intitule **Modèles de notes publiques ou privées pour les incidents** et son formulaire tient sur une page : **Nom du modèle** et **Description du modèle**, tous deux obligatoires, puis le corps. Tant que vous n'en avez aucun, le menu **Modèles** le dit et renvoie vers cette page.

## Publier des notes depuis Slack ou Microsoft Teams

Si vous avez connecté un espace de travail, les intervenants n'ont jamais à quitter le canal. Slack et Microsoft Teams proposent tous deux une action d'ajout de note qui ouvre une boîte de dialogue avec une liste déroulante **Note Type** — **Public Note** (publiée sur la page de statut) ou **Private Note** (lisible uniquement par les personnes qui peuvent voir l'incident) — et une zone de texte **Note**, et qui écrit le résultat directement sur l'incident. Sur un incident privé, il ne demande pas de **Note Type** et ajoute une note privée : voir [Les incidents privés n'acceptent que des notes privées](#les-incidents-privés-nacceptent-que-des-notes-privées).

Trois détails à connaître :

- **Protection contre les doublons** — chaque note enregistre le message Slack dont elle provient (`postedFromSlackMessageId`, au format `channel_id:message_ts`), si bien que plusieurs personnes réagissant au même message produisent une note, pas cinq.
- **Les notes font écho** — publier l'un ou l'autre type de note pousse aussi un message dans le canal d'incident connecté, car l'élément de fil d'activité de la note est créé avec la notification de l'espace de travail activée. Une note publique qui attend une approbation y est poussée une fois publiée : voir [Approbation des notes publiques](#approbation-des-notes-publiques).
- **Publiée au nom de la personne qui l'a demandée** — une note issue de la boîte de dialogue ou d'une réaction est publiée avec les autorisations OneUptime de cette personne ; il lui faut donc l'autorisation de publier ce type de note sur l'incident. En cas de refus, on lui dit pourquoi — dans un message direct sur Slack, et dans la conversation sur Microsoft Teams (dans le fil du message, pour une réaction) — et rien n'est publié.

## Quand une note publique atteint vraiment les abonnés

Créer une note publique avec **Notifier les abonnés de la page de statut** cochée ne garantit pas à lui seul qu'un e-mail part. La note doit franchir une chaîne de vérifications, et chaque échec consigne une raison précise au lieu de lever une erreur :

```mermaid title="Les vérifications que passe une note publique avant que les abonnés en soient informés"
flowchart TB
    note["Note publique publiée"] --> box{"Case Notifier cochée ?"}
    box -->|Non| skipped["Abonnés non notifiés"]
    box -->|Oui| incident{"Incident sur des pages de statut ?"}
    incident -->|Non| skipped
    incident -->|Oui| pages{"Page dans la portée ?"}
    pages -->|Non| skipped
    pages -->|Oui| prefs{"Abonné inscrit ?"}
    prefs -->|Oui| sent["Message envoyé"]
```

1. **Notifier les abonnés de la page de statut** doit être cochée. Sinon, la note est marquée comme ignorée dès sa création. Elle démarre décochée sur les incidents déclarés sans notifier les abonnés.
2. La note doit appartenir à un incident qui existe toujours.
3. L'incident doit avoir au moins un moniteur rattaché — sans moniteur, il n'y a aucune ressource de page de statut vers laquelle acheminer la note.
4. L'indicateur **Visible sur la page de statut** (`isVisibleOnStatusPage`) de l'incident doit être vrai, et l'incident ne doit pas être privé (`isPrivate`). Un incident privé est masqué sur toutes les pages de statut, quoi que dise l'indicateur — voir [Garder un incident hors de la page de statut](/docs/incidents/states-and-severities#garder-un-incident-hors-de-la-page-de-statut).
5. Chaque page de statut que l'incident atteint doit avoir **Afficher les incidents** (`showIncidentsOnStatusPage`) activé. Les pages qu'il atteint sont celles qui listent ses moniteurs, restreintes aux pages auxquelles l'incident est limité, s'il y en a. Un incident qui n'est limité à aucune page ignore les pages qui n'affichent que les incidents qui leur sont limités. Voir [Une page de statut par public](/docs/status-pages/one-status-page-per-audience).
6. Chaque abonné doit satisfaire ses propres préférences — ne pas être désabonné, et être abonné à cette ressource et au type d'événement `Incident` là où la page laisse les abonnés choisir.

> [!NOTE]
> **Les notifications ne sont pas instantanées.** La tâche qui les envoie s'exécute une fois par minute ; attendez-vous donc à environ une minute au plus entre l'enregistrement de la note et le départ du courrier. C'est ce que veut dire **Notification prochaine des abonnés** sur une note, et **Sending Soon** sur les notifications propres de l'incident.

L'en-tête d'une note publique suit tout le parcours avec un badge. Cliquez dessus pour voir le message de statut de la notification, qui dit ce qui s'est passé :

| Badge                                     | Ce que cela veut dire                                                                                                                             |
| ----------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Abonnés non avertis**              | Rien n'a été envoyé : la note a été publiée avec **Notifier les abonnés de la page de statut** décochée, ou l'une des barrières ci-dessus s'est fermée. La raison est consignée. |
| **Notification prochaine des abonnés**    | En file d'attente, en attente de la prochaine exécution de la tâche d'envoi.                                                                      |
| **Notification des abonnés**              | La tâche parcourt la liste des abonnés.                                                                                                           |
| **Abonnés avertis**                  | Le message de chaque abonné a été envoyé. Le message de statut indique, par page de statut, combien sont partis sur chaque canal.                 |
| **Échec de la notification**              | Tous les abonnés ne l'ont pas reçu, ou la tâche s'est arrêtée sur une erreur. Le message de statut dit lequel des deux.                           |

**Envoyé veut dire envoyé.** La tâche attend chaque message : un e-mail ou un SMS compte comme envoyé dès que le serveur de messagerie ou le fournisseur de SMS l'a pris en charge, et un message Slack, Microsoft Teams ou webhook dès que l'autre bout a répondu. Un message refusé, en erreur, ou sans réponse sous 4 minutes compte comme en échec, et un seul échec fait passer le badge à **Échec de la notification** ; les autres abonnés le reçoivent tout de même. Le message de statut ressemble alors à `Not every subscriber was sent this notification: 2 of 61 messages failed. Site 03: 41 email sent. Site 07: 16 email, 2 SMS sent; 2 email failed.` « Envoyé » s'arrête là où OneUptime peut voir : un serveur de messagerie peut encore renvoyer un e-mail plus tard.

:::details Grandes pages et longs envois
Les abonnés d'une page de statut sont parcourus jusqu'à ce que chacun ait été atteint, et 20 messages sont en vol en même temps. Le badge reste sur **Notification des abonnés** jusque-là, et un clic dessus dit combien de messages ont été envoyés jusqu'ici. Un envoi dont le serveur redémarre ou cesse de répondre en cours de route reprend de lui-même avec les abonnés qui ne l'ont pas encore reçu. Voir [Abonnés et annonces](/docs/status-pages/subscribers#vérifier-ce-qui-a-été-envoyé).
:::

### Renvoyer la notification d'une note

Cliquez sur le badge de notification d'une note pour voir ce qui s'est passé. Une note dont la notification a échoué propose **Réessayer la notification**, et une note dont la notification est partie propose **Renvoyer la notification**. Les deux demandent d'abord confirmation : la confirmation liste les pages de statut que la note atteindrait maintenant, avec un nombre « jusqu'à » par canal, ou dit qu'elle n'atteindrait personne, et explique ce qui va se passer. Les deux remettent la note en attente pour que la prochaine exécution la prenne. **Renvoyer la notification** l'envoie à chaque page de statut que l'incident atteint maintenant, y compris aux abonnés qui l'ont déjà reçue. **Réessayer la notification** l'envoie uniquement aux abonnés qui ne l'ont pas encore reçue, sauf si vous cochez **La renvoyer à tous les abonnés, y compris ceux qui l'ont déjà reçue**. Si vous avez changé les pages auxquelles l'incident est limité depuis la publication de la note, elle part vers les pages auxquelles il est limité maintenant. Une note publiée avec **Notifier les abonnés de la page de statut** décochée ne propose ni l'une ni l'autre, car elle n'a jamais été destinée à être envoyée, et aucune n'est proposée tant qu'une notification est encore en file d'attente ou en cours d'envoi. Les notes publiques des événements de maintenance et des épisodes d'incident ne gardent **Réessayer la notification** qu'après un échec.

Renvoyer la notification d'une note dit à chaque abonné ce que dit la note, exactement comme sa publication ; cela demande donc l'autorisation de publier des notes publiques qui notifient les abonnés en plus de l'autorisation de modifier les notes publiques. Par l'API, c'est la même mise à jour que fait le tableau de bord, en remettant `subscriberNotificationStatusOnNoteCreated` à `Pending` ; elle est refusée pour un appelant sans ces autorisations, pour une note publiée sans notifier les abonnés, et pendant l'envoi de la notification de la note.

:::details Comment reprend la notification « créé » de l'incident
La notification « créé » de l'incident garde aussi une trace des pages de statut auxquelles elle a tout envoyé, et **Réessayer** sur la **Vue d'ensemble** de l'incident les ignore. Sur les autres pages, elle reprend avec les abonnés qui ne l'ont pas encore reçue. La confirmation de **Réessayer** propose **La renvoyer à chaque page de statut, y compris les pages déjà atteintes**, ce qui la transforme en **Renvoyer à toutes les pages**, et **Renvoyer** après un succès l'envoie de nouveau à chaque page. Voir [Une page de statut par public](/docs/status-pages/one-status-page-per-audience#ajouter-des-pages-de-statut).
:::

### Modifier une note publique

**Modifier une note publique se fait en silence, sauf si vous le demandez.** Le formulaire de modification de la note a une case **Notifier les abonnés de cette mise à jour**, décochée à chaque fois. Cochez-la pour un changement dont les abonnés doivent être informés et ils reçoivent la note modifiée, marquée comme mise à jour ; la note affiche alors un second badge pour la mise à jour à côté du badge d'origine, avec son propre **Réessayer la notification** après un échec :

| Badge de mise à jour                | Ce que cela veut dire                                 |
| ----------------------------------- | ----------------------------------------------------- |
| **Mise à jour en file d'attente**   | En attente de la prochaine exécution de la tâche d'envoi. |
| **Envoi de la mise à jour**         | La tâche parcourt la liste des abonnés.               |
| **Mise à jour envoyée**             | Chaque abonné a reçu la note modifiée.                |
| **Échec de la mise à jour**         | Tous les abonnés ne l'ont pas reçue.                  |
| **Mise à jour non envoyée**         | L'une des barrières ci-dessus l'a arrêtée.            |

Une mise à jour envoyée n'est pas reproposée : modifiez la note avec la case cochée pour envoyer le dernier texte, ou renvoyez la note elle-même. Si la notification d'origine n'est pas encore partie, aucune mise à jour distincte n'est envoyée — l'original porte la modification. Si elle est en cours d'envoi à ce moment-là, la mise à jour attend qu'elle se termine puis part. La case et le **Réessayer la notification** de la mise à jour demandent les mêmes autorisations que le renvoi de la notification de la note ; sans elles, vous pouvez toujours modifier la note, sans notifier personne. Voir [Abonnés et annonces](/docs/status-pages/subscribers#informer-les-abonnés-dune-modification).

Le message que reçoivent réellement les abonnés est construit à partir d'un modèle par page de statut et par canal — e-mail, SMS, Slack et Microsoft Teams ont chacun leur propre modèle pour l'événement **Note d'incident créée**, avec des variables pour le nom et l'URL de la page de statut, le lien de détails, les ressources affectées, la gravité et le titre de l'incident, le corps de la note, les étiquettes de l'incident, ses pages de statut affectées et ses champs personnalisés, et un lien de désabonnement propre à chaque abonné. Les messages par défaut par e-mail, Slack et Microsoft Teams listent aussi les champs personnalisés de l'incident marqués **Inclure dans les notifications aux abonnés**, avec leurs valeurs actuelles. Voir [Abonnés et annonces](/docs/status-pages/subscribers) pour la configuration de ces modèles et de ces canaux.

## Approbation des notes publiques

Un projet peut faire approuver ses notes publiques avant que les clients les lisent, pour que quelqu'un vérifie une mise à jour, par exemple sur une faille de sécurité, avant qu'elle ne parte. L'approbation est désactivée tant qu'un Propriétaire du projet ou un Administrateur du projet ne l'active pas et ne choisit pas qui approuve : dans **Incidents → Paramètres → Modèles et notes → Approbation des notes publiques** pour les incidents et les épisodes d'incident, et dans **Maintenance planifiée → Paramètres → Approbation des notes publiques** pour les événements de maintenance. Voir [Approbation des notes publiques](/docs/incidents/settings#approbation-des-notes-publiques).

Tant qu'elle est activée, l'éditeur indique que la note est publiée une fois approuvée et nomme qui l'approuve, et **Publier la mise à jour** devient **Envoyer pour approbation**. La note est enregistrée avec le badge **En attente d'approbation** et indique en dessous qui peut l'approuver et, s'il y a plusieurs étapes, celle qu'elle attend. Tant qu'elle n'est pas approuvée, une note :

- n'apparaît sur aucune page de statut, ni dans aucun de leurs flux RSS et Atom ;
- ne prévient aucun abonné : sa notification part quand elle est publiée, si **Notifier les abonnés à la page de statut** était coché. Voir [Notes publiques en attente d'approbation](/docs/status-pages/subscribers#notes-publiques-en-attente-dapprobation) ;
- n'est pas publiée dans les canaux Slack, Microsoft Teams, Mattermost ou Matrix de l'incident, et ses propriétaires n'en sont informés qu'une fois qu'elle est publiée ;
- ne démarre aucun flux de travail et reste à l'écart de ce que lit OneUptime AI, si bien qu'elle n'apparaît jamais dans une note rédigée par l'IA ;
- ne montre ses images qu'aux membres du projet.

Toute nouvelle note publique attend, où qu'elle soit écrite : dans le tableau de bord, par l'API, par un flux de travail ou OneUptime AI, depuis Slack, Microsoft Teams ou Mattermost, par le rappel d'une règle de SLA ou avec un changement d'état.

**Approuver et rejeter.** Les personnes que nomme l'étape attendue par une note, et les membres des équipes qu'elle nomme, voient **Approuver** et **Rejeter** sur la note, et sont prévenus qu'elle attend par les paramètres de notification qu'ils ont choisis : voir [Approbation des notes publiques](/docs/notifications/notification-settings#approbation-des-notes-publiques). À la dernière étape, **Approuver** devient **Approuver et publier**, et la note est publiée aussitôt, datée du moment de sa publication, sauf si son heure a été choisie à l'écriture. Une fois publiée, elle porte le badge **Approuvé** et une ligne qui nomme qui l'a approuvée, et son entrée dans le fil d'activité comme son message dans les canaux de l'incident se terminent par les mêmes noms. **Rejeter** demande **Pourquoi la rejetez-vous ?**, et l'auteur de la note voit la raison. Personne n'approuve ni ne rejette une note qu'il a envoyée, personne n'approuve deux étapes de la même note, et une clé d'API n'approuve rien : les approbateurs sont des personnes.

**La renvoyer.** Une note rejetée reste hors des pages de statut, marquée **Rejeté**. Qui peut la modifier peut la changer, ou l'envoyer telle quelle avec **Renvoyer pour approbation** ; dans les deux cas, son approbation reprend à la première étape. Modifier une note qui attend encore relance aussi son approbation : une approbation porte sur les mots qui lui ont été soumis.

**Modifier une note publiée.** Une modification attend aussi. Le formulaire de modification le dit, et **Envoyer la modification pour approbation** l'enregistre. Les pages de statut continuent d'afficher la note telle qu'elle a été approuvée, la note montre la modification sous **Modification proposée**, marquée **Modification en attente d'approbation** ou, une fois rejetée, **Modification rejetée**, et **Retirer la modification** l'abandonne. Les fichiers d'une note publiée ne peuvent pas changer tant que l'approbation est activée : publiez plutôt une nouvelle note avec les fichiers. Une modification envoyée pendant que quelqu'un décide de la note n'est pas enregistrée : actualisez la page et refaites-la.

**Désactiver l'approbation.** Dès lors, les nouvelles notes sont publiées dès qu'elles sont postées. Une note qui attendait encore, ou qui a été rejetée, propose **Publier maintenant** à qui peut la modifier, ce qui la publie telle quelle, sans approbation, et le fil d'activité le signale.

**Depuis Slack, Microsoft Teams et Mattermost.** Le formulaire d'ajout de note indique qu'une note publique est publiée sur la page de statut une fois approuvée. Qui en envoie une apprend qu'elle a été envoyée pour approbation et qui elle attend : dans un message que lui seul voit dans Slack et Mattermost, et dans la conversation dans Microsoft Teams. Une note enregistrée à partir d'une réaction 📣 ou 📢 dit la même chose dans sa confirmation. Le canal apprend l'existence de la note quand elle est publiée.

**Approuver depuis Slack, Microsoft Teams et Mattermost.** Les approbateurs qui activent Slack, Microsoft Teams ou Mattermost pour **Approbation des notes publiques** dans **Paramètres utilisateur → Paramètres de notification** y reçoivent la note, dans un message direct de OneUptime : qui l'a envoyée, l'étape qu'elle attend, et des boutons pour l'approuver, la rejeter ou l'ouvrir dans OneUptime. Un clic décide en tant que compte OneUptime auquel leur compte de chat est connecté, selon les mêmes règles que les boutons de la note, et un rejet y demande aussi une raison. Eux seuls voient la réponse. Si quelqu'un d'autre a décidé avant, ou si la note ou ses étapes ont changé après l'envoi du message, rien n'est décidé et la réponse dit ce qui s'est passé. Une fois la note décidée, le message de chaque approbateur à son sujet change pour dire ce qui s'est passé, et ne garde que son lien vers OneUptime. Quand les étapes d'approbation changent pendant qu'elle attend, les messages sur une étape qu'elle n'attend plus changent de la même façon, ainsi que celui de toute personne que son étape ne sollicite plus ; ceux qu'elle attend désormais reçoivent leur propre message, avec les boutons. Voir [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams) et [Mattermost](/docs/workspace-connections/mattermost).

Le fil d'activité enregistre chaque étape comme une entrée `PublicNoteApproval` : une note envoyée pour approbation, approuvée ou rejetée, une modification retirée, ou une note publiée sans approbation. Ces entrées ne sont pas publiées dans les canaux de discussion ; la note publiée, si.

## Le fil d'activité de l'incident

La carte **Fil d'activité de l'incident** se trouve en bas de la colonne de gauche de la page **Vue d'ensemble** de l'incident. C'est l'histoire de l'incident sous forme de chronologie. Chaque jour a un titre avec sa date, indique quand il s'agit d'aujourd'hui ou d'hier, et nomme le fuseau horaire des heures : celui de vos paramètres utilisateur, ou à défaut celui de votre navigateur. Chaque élément affiche l'heure à laquelle il s'est produit, sauf si l'élément au-dessus s'est produit dans la même minute, et pour la dernière heure, il y a combien de temps ; pointez l'heure pour voir la date et l'heure complètes. À côté de l'heure se trouvent l'icône du type de l'élément et une phrase qui commence par l'avatar et le nom de qui l'a provoqué. Ce que quelqu'un a écrit, comme une note ou une cause racine, est mis à part dans une carte sous cette phrase. Trois éléments ou plus du même type à la suite en moins de cinq minutes, comme des mises à jour d'astreinte, des notifications aux propriétaires ou aux abonnés, ou des règles exécutées, se replient sous le premier, derrière un bouton qui affiche les autres. Par défaut, les éléments les plus récents sont en haut.

Certains éléments portent des détails supplémentaires — une notification aux propriétaires nomme, par exemple, les propriétaires qu'elle a atteints et ceux qu'elle n'a pas atteints, avec la raison, et une notification aux abonnés liste chaque page de statut à laquelle elle est allée, avec le nombre de messages envoyés et en échec sur chaque canal et l'objet sous lequel son e-mail est parti, suivi, quand elle en a envoyé, des valeurs de champs personnalisés qu'elle a placées dans un message, sous **Custom fields sent**. Ces détails se déplient sous l'élément : **Afficher les propriétaires** sur une notification aux propriétaires, **Afficher le rapport complet** sur la cause racine qu'une investigation par IA a publiée, et **Afficher les détails** sur les autres. **Masquer les détails** les replie.

Une note s'écrit en haut de la carte, dans l'éditeur des pages de notes ; l'incident et sa chronologie restent ainsi sous vos yeux pendant que vous écrivez :

- **Écrivez une note privée…** — l'éditeur de la page **Notes privées**, ouvert depuis la ligne qui porte ce texte : rédigez la note, puis **Ajouter la note**.
- **Ajouter une note publique** — l'éditeur de la page **Notes publiques**, ouvert à côté de cette ligne ou avec **Publier une mise à jour** en haut de la page : rédigez la note, puis **Publier la mise à jour**. Les modèles, **Rédiger avec l'IA**, les pièces jointes, **Notifier les abonnés à la page de statut** avec qui elle atteindra, et **Aperçu** sont tous là. La note est publiée maintenant ; pour l'antidater, choisissez **Publiée maintenant**.

L'éditeur ouvert indique toujours laquelle des deux vous écrivez. **Privé** et **Public** y changent le type de ce que vous avez écrit, sauf si vous avez déjà commencé une note de l'autre type : ils mènent alors à ce brouillon, et votre texte reste où il était. Une personne qui ne peut écrire qu'un seul type se voit proposer celui-là. Pour une personne qui ne peut en écrire aucun, **Publier une mise à jour** est verrouillé, avec le nom de l'autorisation manquante. Une fois une note publiée, l'éditeur se replie et le fil l'affiche.

L'en-tête de la carte a aussi un menu **Actions** pour agir sans quitter la chronologie :

- **Exécuter le runbook** — lance un [runbook](/docs/runbooks/index) sur cet incident.
- **Exécuter la politique d'astreinte** — alerte une ou plusieurs politiques à la demande. Chaque politique choisie alerte ses personnes jusqu'à ce que l'une d'elles réponde ou que l'incident soit résolu, même si quelqu'un a déjà pris l'incident en compte. Elle est désactivée sur un incident résolu, et les politiques archivées, qui n'alertent personne, ne sont pas proposées. Activez **Les alerter comme observateurs** pour plutôt tenir informées les personnes des politiques : leur réponse indique seulement qu'elles ont vu l'alerte, et l'incident n'est pas pris en compte.

Tout le reste se trouve derrière le bouton **⋯** à côté, le même bouton **Plus d'options** que l'en-tête de carte d'un tableau, pour que l'en-tête affiche le moins de boutons possible :

- **Plus récents d'abord** / **Plus anciens d'abord** — l'ordre de lecture du fil. Une coche marque celui en usage, et votre navigateur retient le choix pour le fil de chaque incident.
- **Filtrer par type d'événement** — une boîte de dialogue qui liste les types d'événements du fil, chacun avec l'icône que portent ses éléments, et un champ de recherche quand la liste est longue. Cochez ceux à afficher et choisissez **Appliquer les filtres** ; sans rien de coché, tous les types d'événements s'affichent. Tant que le fil est filtré, un encadré au-dessus indique combien de types d'événements il montre, avec une puce pour chacun, **Modifier les filtres** et **Effacer les filtres**. Le filtre n'est pas enregistré : quittez l'incident et son fil affiche de nouveau tout.
- **Actualiser** — recharge le fil.

> [!NOTE]
> **Le fil est en ajout seul, et ce n'est pas votre journal d'audit.** L'API permet de créer et de lire des éléments du fil mais pas de les modifier ni de les supprimer, si bien que personne ne peut réécrire discrètement l'histoire d'un incident. Il n'est pas permanent non plus : sur les installations facturées, les lignes du fil de plus de trois ans sont supprimées. Pour une trace durable de qui a changé quoi, utilisez **Avancé → Journaux d'audit** dans le menu latéral de l'incident.

## Ce que consigne le fil

Les éléments du fil sont écrits par le service des incidents lui-même, par les deux services de notes, par la chronologie d'état, par les changements de propriétaires et de membres, par la liaison et la dissociation d'alertes, par les moteurs de règles, par l'exécution d'astreinte, par les exécutions d'investigation et de post-mortem de l'IA, et par les tâches planifiées de notification. Les types d'événements couvrent :

- **L'incident lui-même** — `IncidentCreated`, `IncidentUpdated`, `IncidentStateChanged`. Une entrée `IncidentUpdated` consigne ce qu'une modification a changé : le titre, la description, la cause racine, les notes de remédiation, les étiquettes, la gravité, les moniteurs et le statut qui leur est appliqué, et les pages de statut ajoutées à la portée de l'incident ou retirées. Elle a une ligne pour chaque valeur qui a changé et aucune pour une valeur enregistrée telle quelle, si bien qu'enregistrer une carte sans rien changer, ou un client d'API ou un flux de travail qui réécrit l'incident tel qu'il est, n'ajoute aucune entrée. Un texte qui se lit pareil est le même (fins de ligne et espaces autour mis à part), et des étiquettes sont les mêmes si l'ensemble est le même dans n'importe quel ordre ; une valeur effacée se lit comme retirée, et retirer toutes les étiquettes comme « All labels removed. ». Les entrées **Alert updated** d'une alerte fonctionnent de la même façon.
- **Notes et comptes rendus** — `PublicNote`, `PublicNoteApproval`, `PrivateNote`, `RootCause`, `RemediationNotes`, `PostmortemNote`. Un élément `PostmortemNote` est écrit quand la note du post-mortem change, pas à chaque enregistrement du post-mortem.
- **Personnes** — `OwnerUserAdded`, `OwnerTeamAdded`, `OwnerUserRemoved`, `OwnerTeamRemoved`, `IncidentMemberAdded`, `IncidentMemberRemoved` et `ChannelMemberAdded`, affiché comme **Membre ajouté au canal**, pour une personne ajoutée au canal Slack, Mattermost ou Matrix de l'incident depuis sa page. Voir [Qui est dans le canal d'un enregistrement](/docs/workspace-connections/slack#qui-est-dans-le-canal-dun-enregistrement).
- **Alertes liées** — `AlertLinked` et `AlertUnlinked`, affichées comme **Alerte liée** et **Alerte dissociée**.
- **Notifications** — `OwnerNotificationSent`, `SubscriberNotificationSent`, `OnCallPolicy`, `OnCallNotification`.
- **Automatisation** — `LabelRuleExecuted`, `OwnerRuleExecuted`, `PrivacyRuleExecuted`, `OnCallRuleExecuted`, `AutoRemediation` et `EpisodeNotOpened`, affiché comme **Épisode non ouvert**, quand une règle de regroupement correspondait à l'incident mais n'a pas pu lui ouvrir d'épisode : l'entrée dit pourquoi, et l'incident n'est dans aucun épisode tant que vous ne l'ajoutez pas à un épisode.
- **Appels vidéo** — `VideoCallStarted`, `VideoCallFailed`, `VideoCallTranscriptAdded`, `VideoCallTranscriptRemoved` et `VideoCallSummary` : un appel démarré pour l'incident, avec son lien pour rejoindre, la raison pour laquelle un fournisseur n'a pas pu en démarrer un, la transcription d'un appel, ajoutée par quelqu'un, lue chez son fournisseur ou retirée, ou ce que OneUptime AI y a lu, qui est aussi publié dans les canaux de l'incident. Voir [Appels vidéo](/docs/workspace-connections/video-calls).

Les entrées d'astreinte racontent comment chaque alerte s'est passée. L'entrée d'une alerte est écrite au moment où ses notifications sont envoyées, avant que OneUptime ne sache si elles arrivent, et nomme les canaux par lesquels elles partent : « On-call policy Payments is paging Nitin Kumar via push notification and email at Level 1 of 3. » Une notification que le « Comment me joindre » de la personne envoie plus tard, comme un appel dix minutes après, a sa propre entrée (« … is paging Nitin Kumar again via phone call … »), tout comme une notification qui n'a pas pu être envoyée (« … could not page Nitin Kumar via email … »). Un appel auquel la personne n'a pas répondu en a une aussi, dès que Twilio indique qu'il a sonné sans réponse ou trouvé la ligne occupée : « Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. » Un appel auquel la messagerie vocale a répondu compte aussi comme non décroché, et son entrée dit si un message a été laissé : « … It went to voicemail, and a message was left. » Chaque canal est nommé une fois par alerte, si bien qu'une notification push répétée jusqu'à ce que quelqu'un réponde n'ajoute pas une ligne chaque minute. Une réponse nomme la notification d'où elle vient : « Nitin Kumar acknowledged the page from on-call policy Payments at Level 1 of 3 via phone call. » Une alerte acquittée autrement, par exemple dans OneUptime lui-même ou dans l'application OneUptime On-Call, ne nomme aucun canal. Le fil d'activité ne dit jamais pourquoi une notification n'a pas pu être envoyée, car la raison donnée par un fournisseur peut contenir un numéro de téléphone ou une adresse e-mail : les **Journaux de notification** de l'incident et les propres **Journaux d'astreinte** de la personne indiquent pourquoi.

Chaque type a sa propre icône, si bien que vous pouvez parcourir un long fil et repérer les changements d'état au milieu du bavardage. L'analyse de cause racine générée par l'IA est marquée distinctement et rendue dans un mode Markdown restreint. L'élément **Incident créé**, l'élément qui consigne un nouveau titre et les éléments d'entrée ou de sortie d'un épisode affichent un titre exactement tel qu'il a été saisi : ils échappent `\`, `[`, `]`, `*`, `_`, `~`, les accents graves et \< dans le titre, si bien qu'un titre ne peut pas devenir une image, du HTML brut, une mention Slack comme \<!here\>, un lien dont le texte cache sa destination, ni du gras, de l'italique ou du code. Une adresse dans un titre s'affiche toujours comme un lien vers cette même adresse.

Chaque élément nomme qui a fait le changement : la personne, avec sa photo, ou, pour un changement fait avec une clé d'API du projet, comme un incident que Jira Automation crée via l'API ou une note qu'un script publie, la clé, sous le nom qu'elle portait alors et marquée **Clé API**, comme la nomme le journal d'audit. Un changement que OneUptime a fait lui-même, par une règle ou une tâche de notification, ne nomme personne. Son message dans les canaux Slack et Microsoft Teams de l'incident commence par la même personne ou la même clé, jamais par la personne dont parle l'élément ; quelqu'un qui y a connecté son compte est nommé comme cet espace de travail le connaît. Quand un flux de travail ou un moniteur donne un rôle à quelqu'un, l'élément nomme le flux de travail ou le moniteur, et quelqu'un qui se donne un rôle à lui-même apparaît comme l'ayant pris. Le nom de chaque personne mène à sa page sous **Utilisateurs**.

La liaison d'une alerte est aussi consignée sur l'alerte. Les alertes ont leur propre fil, où le même changement apparaît comme **Liée à un incident** (`LinkedToIncident`) ou **Dissociée d'un incident** (`UnlinkedFromIncident`), en nommant l'incident. Seules les entrées **Alerte liée** et **Alerte dissociée** de l'incident sont publiées dans Slack et Microsoft Teams, si bien que chaque liaison est annoncée une fois. Un incident déclaré à partir d'alertes reçoit une seule entrée **Alerte liée** qui les liste toutes au lieu d'une par alerte, et le titre d'une alerte ou d'un incident privé est omis de l'entrée de l'autre côté. Voir [Alertes liées](/docs/incidents/linked-alerts).

Les fils respectent la confidentialité des incidents : pour les incidents privés, les lectures du fil sont filtrées de la même façon que l'incident.

## Propriétaires

Les propriétaires sont les personnes et les équipes responsables d'un incident. Ce sont eux que visent les notifications de tout ce qui lui arrive — et ce sont eux qui font qu'un incident ne passe pas inaperçu pendant que chacun suppose qu'un autre s'en occupe.

Ouvrez **Équipe → Propriétaires** dans le menu latéral de l'incident. La carte **Propriétaires** affiche un badge de compteur et décrit les propriétaires comme les personnes et équipes responsables de cet incident, notifiées des changements, avec un décompte du type « 2 people · 1 team ». Les propriétaires s'affichent en avatars superposés ; en survoler un montre l'e-mail de la personne ou indique que l'entrée est une **Équipe**. La **Vue d'ensemble** de l'incident nomme aussi ses propriétaires dans son en-tête, équipes d'abord : jusqu'à trois, puis un lien vers les autres sur cette page. Tant que l'incident est ouvert, **Ajouter** sous eux ouvre, directement dans l'en-tête, la même liste que **Ajouter un propriétaire** sur cette page : cliquez sur une personne ou une équipe pour en faire un propriétaire ; l'en-tête la nomme aussitôt, et la liste reste ouverte pour le suivant. Tant qu'un incident ouvert n'a aucun propriétaire, **Ajouter** prend leur place et ouvre cette même liste ; un incident résolu affiche **Aucun**.

- Cliquez sur **Ajouter un propriétaire** pour ouvrir un sélecteur avec un champ de recherche de personnes ou d'équipes.
- Cliquez sur le contrôle de retrait d'un avatar pour ouvrir la confirmation **Supprimer le propriétaire**, puis sur **Supprimer**.
- Tant qu'il n'y a aucun propriétaire, la carte le dit et vous invite à ajouter un coéquipier ou une équipe pour qu'ils soient notifiés des changements.

Les utilisateurs propriétaires et les équipes propriétaires sont des enregistrements distincts — ajouter une équipe fait de chaque membre de cette équipe un propriétaire pour les notifications, sans les lister un par un. Par l'API, ce sont `/api/incident-owner-user` et `/api/incident-owner-team`.

Seules les équipes et les membres de votre propre projet peuvent être propriétaires. Le sélecteur ne propose qu'eux, et les propriétaires ajoutés par l'API, Terraform ou un flux de travail y sont soumis aussi : une équipe d'un autre projet, ou une personne qui n'est pas membre du projet, est refusée.

## Comment les propriétaires sont attribués

Cinq chemins mènent à la liste des propriétaires :

- **À la déclaration** — la personne qui déclare un incident en devient propriétaire, et **Propriétaires**, sous **Plus de champs** dans **Déclarer un incident**, en ajoute d'autres : chaque équipe dont elle est membre est à un clic, sous le champ. Voir [Qui en sera propriétaire](/docs/incidents/declaring-incidents#qui-en-sera-propriétaire).
- **Depuis un modèle d'incident** — les modèles portent un champ **Propriétaires** : les personnes et les équipes propriétaires de l'incident, qui seront notifiées quand il est créé ou mis à jour, choisies dans la même liste qu'**Ajouter un propriétaire**. Créer un incident à partir du modèle les préremplit, et ils sont ajoutés avant que les canaux Slack et Microsoft Teams de l'incident ne soient créés, si bien qu'une règle de notification qui porte sur le propriétaire de l'incident leur correspond, et qu'une règle qui invite les propriétaires d'incident dans un nouveau canal les invite aussi. Le tableau de bord, et l'étape **Créer : Incident (un seul)** d'un flux de travail avec un **Modèle d'incident** choisi, les ajoutent sans la notification « vous avez été ajouté » ; un [formulaire](/docs/forms/on-submit) avec un modèle les notifie, et retient la notification **Incident créé** de l'incident jusqu'à ce qu'ils soient ajoutés. Voir [Déclarer un incident](/docs/incidents/declaring-incidents).
- **Depuis les règles de propriétaire des incidents** — les règles correspondantes ajoutent des propriétaires automatiquement à la création, puis de nouveau quand la gravité ou les étiquettes de l'incident changent.
- **À la création par l'API** — les utilisateurs et équipes propriétaires passés avec l'appel de création sont ajoutés de la même façon, avant la création des canaux, et sans la notification « vous avez été ajouté ».
- **À la main** — le contrôle **Ajouter un propriétaire** de la page **Propriétaires**, à tout moment de l'incident, ou **Ajouter** sous les propriétaires dans l'en-tête de la **Vue d'ensemble** tant qu'il est ouvert.

Ajouter deux fois la même personne est sans risque ; les propriétaires déjà attribués ne sont pas dupliqués.

## Règles de propriétaire des incidents

Les **Règles de propriétaire des incidents** attribuent automatiquement des utilisateurs et des équipes propriétaires quand des incidents correspondants sont créés — la couche d'acheminement qui fait qu'un incident de base de données arrive à l'équipe base de données sans que personne n'y pense. Vous les trouvez dans **Incidents → Règles → Règles de propriétaire**, avec le reste de l'automatisation des incidents, couverte dans [Paramètres et automatisation des incidents](/docs/incidents/settings).

Le formulaire de règle a deux étapes — **Correspondance**, les conditions qu'un incident doit remplir, puis **Propriétaires**, ce que la règle ajoute :

- **Propriétaires** — **Ajouter un propriétaire** ouvre une liste unique de personnes et d'équipes ; cliquez sur chacune pour l'ajouter, et retirez un choix avec le **×** de sa puce. Quand la règle correspond, chaque personne et équipe choisie est ajoutée comme propriétaire, et les propriétaires déjà attribués ne sont pas dupliqués.
- **Hériter des propriétaires**, replié sous **Propriétaires** — attribue les propriétaires à partir d'entités liées au lieu de les nommer. **Hériter des propriétaires des moniteurs** fait de chaque propriétaire des moniteurs de l'incident un propriétaire de l'incident, et **Hériter des propriétaires des hôtes**, **Hériter des propriétaires des clusters Kubernetes**, **Hériter des propriétaires des hôtes Docker**, **Hériter des propriétaires des hôtes Podman** et **Hériter des propriétaires des services** font de même pour ces ressources. En dernier dans la section, **Équipe du créateur** liste des équipes : si la personne qui déclare un incident correspondant fait partie de l'une d'elles, cette équipe devient aussi propriétaire. Voir [L'équipe du créateur](/docs/configuration/label-and-owner-rules#léquipe-du-créateur).

Une nouvelle règle doit ajouter quelqu'un : choisissez au moins un propriétaire, activez un interrupteur **Hériter des propriétaires**, ou ajoutez une équipe sous **Équipe du créateur**. L'API et Terraform refusent aussi une nouvelle règle qui n'ajoute personne. Son **Nom** est rempli à partir des propriétaires que vous choisissez — ou, pour une règle qui ne fait qu'hériter, à partir de ses interrupteurs (_Hériter des propriétaires : moniteurs_) — jusqu'à ce que vous tapiez un nom à vous. Modifier une règle n'exige jamais de propriétaires, si bien qu'une ancienne règle qui n'ajoute rien peut toujours être renommée ou désactivée ; la liste la marque **N'ajoute rien**. Voir [Règles d'étiquettes et de propriétaires](/docs/configuration/label-and-owner-rules).

**Notifier les propriétaires**, sous **Plus de champs**, décide si les personnes sont prévenues. Laissez-le activé pour un véritable acheminement ; désactivez-le pour ajouter des propriétaires en silence — utile quand une règle est une commodité de suivi plutôt qu'une alerte.

Chaque exécution de règle est écrite dans le fil d'activité de l'incident, si bien que vous pouvez toujours savoir si une personne a été ajoutée par une règle ou par un humain.

Les règles s'exécutent quand un incident est déclaré, puis de nouveau chaque fois que sa gravité ou ses étiquettes changent tant qu'il est ouvert. Un incident dont la gravité est relevée à un niveau auquel une règle correspond, ou qui reçoit une étiquette à laquelle une règle correspond, reçoit alors les propriétaires de cette règle, notifiés comme la règle le dit, et son fil d'activité indique que la règle lui correspond désormais, et pourquoi : c'est ainsi qu'une équipe reprend un incident dès qu'il s'avère toucher toute l'organisation. Les propriétaires ne sont jamais retirés quand l'incident ne correspond plus.

## Ce dont les propriétaires sont notifiés

Cinq tâches notifient les propriétaires, chacune s'exécutant une fois par minute :

| Notification                  | Quand                                                        | Objet de l'e-mail                                              |
| ----------------------------- | ------------------------------------------------------------ | -------------------------------------------------------------- |
| **Incident créé**             | Environ une minute après la déclaration de l'incident.       | `[New Incident {number}] - {title}`                            |
| **Une note a été publiée**    | Une note publique *ou* privée est publiée.                   | `[Update Incident {number}] - {title}`                         |
| **L'état a changé**           | L'incident passe à un autre état.                            | `[{State} Incident {number}] - {title}`                        |
| **Vous avez été ajouté**      | Vous êtes ajouté comme propriétaire.                         | `You have been added as the owner of Incident {number} - {title}` |
| **Toujours non résolu**       | Un rappel, piloté par l'heure du prochain rappel de l'incident. | `[Reminder] Incident {number} is still {state} - {title}`   |

Chaque notification part sur les canaux que la personne a activés dans **Paramètres utilisateur → Paramètres de notification** — e-mail, SMS, appel vocal, push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost ou webhook — qui décident de ce qui est réellement envoyé. Chaque destinataire peut désactiver chacune individuellement — les réglages par utilisateur sont formulés comme l'envoi des notifications d'incident créé, de note publiée, de changement d'état, d'ajout de propriétaire, d'affectation de membre et de rappel tant que l'incident est ouvert. Quelqu'un qui ne veut qu'un appel pour les changements d'état peut avoir exactement cela. Voir [États et sévérités des incidents](/docs/incidents/states-and-severities) pour ce que signifie un changement d'état. Si OneUptime s'arrête pendant qu'il envoie une notification, les personnes qu'il n'avait pas encore atteintes la reçoivent quand OneUptime revient, quelques minutes plus tard, et personne ne la reçoit deux fois.

**Les incidents sans propriétaire ne sont pas muets.** Si un incident n'a aucun propriétaire, les tâches de notification se rabattent sur les Propriétaires du projet, pour que rien ne se perde. La notification **Incident créé** attend d'abord les propriétaires de l'incident : elle part environ une minute après la déclaration de l'incident, vers tous les propriétaires qu'il a à ce moment-là, y compris ceux qu'un script, un flux de travail ou l'API ajoute juste après l'avoir créé, et vers les Propriétaires du projet seulement s'il n'en a toujours aucun. Quelqu'un que l'appel d'astreinte de l'incident a déjà atteint n'est pas notifié à nouveau. Si OneUptime redémarre pendant la déclaration de l'incident, la notification part quand même, avec au plus quelques minutes de retard.

**Le fil dit ensuite qui a été prévenu.** Sous **Afficher les propriétaires**, l'entrée de la notification nomme les propriétaires qu'elle a atteints et ceux qu'elle n'a pas atteints, avec la raison, par exemple que la notification est désactivée dans leurs paramètres. Quand elle n'a atteint personne, l'entrée le dit. Une notification désactivée par défaut, comme celle d'une note, ne laisse aucune entrée tant qu'aucun propriétaire ne l'a activée. La carte **Qui a été prévenu** de la **Vue d'ensemble** dit sur quel canal chacun a été prévenu, et ce qui a échoué.

## Étapes suivantes

:::cards
- [Paramètres et automatisation des incidents](/docs/incidents/settings): Règles de propriétaire, modèles de notes et le reste de l'automatisation.
- [Abonnés et annonces](/docs/status-pages/subscribers): Où finissent les notes publiques et qui les reçoit.
- [Une page de statut par public](/docs/status-pages/one-status-page-per-audience): Quelles pages de statut atteignent les notes d'un incident.
- [États et sévérités des incidents](/docs/incidents/states-and-severities): La machine à états qui alimente la moitié du fil.
:::
