# Post-mortems

Un post-mortem est le compte rendu après un incident : ce qui s'est passé, pourquoi, ce que cela a coûté à vos utilisateurs et ce qui change désormais. Dans OneUptime, vous le rédigez sur l'incident lui-même. Votre équipe le rédige ensemble : toute personne qui l'a ouvert voit chaque modification au fil de la saisie, et peut commenter ses mots et mentionner les personnes dont il a besoin. Il peut partir de votre propre modèle ou d'un brouillon de OneUptime AI, et il peut être publié sur votre page de statut comme dernière mise à jour de l'incident. Chaque post-mortem a aussi un statut, et **Incidents → Post-mortems** liste le post-mortem de chaque incident, pour voir ceux qui restent à faire.

:::cards
- [Rédiger un post-mortem](#rédiger-un-post-mortem): Sur la page Post-mortem de l'incident, ensemble et en direct.
- [Commenter et mentionner des personnes](#commenter-et-mentionner-des-personnes): Discuter de ses mots, et faire intervenir les personnes dont il a besoin.
- [Historique des versions](#historique-des-versions): Chaque version précédente, pour comparer et restaurer.
- [Partir d'un modèle ou d'un brouillon de l'IA](#partir-dun-modèle-ou-dun-brouillon-de-lia): Votre plan, ou un plan que OneUptime AI remplit.
- [Le publier sur votre page de statut](#le-publier-sur-votre-page-de-statut): Le montrer aux clients, et prévenir les abonnés une seule fois.
- [Suivre où en est chaque post-mortem](#suivre-où-en-est-chaque-post-mortem): Non démarré, Brouillon, Achevé, ou un statut à vous.
- [Voir tous les post-mortems](#voir-tous-les-post-mortems): Filtrer par propriétaire, gravité et statut pour trouver ceux qui restent à faire.
- [Suivre les actions à mener](#suivre-les-actions-à-mener): Ce que l'équipe va faire, qui est propriétaire de chaque action et ce qu'elle est devenue.
- [Post-mortems des épisodes](#post-mortems-des-épisodes): Un seul compte rendu pour un groupe d'incidents.
:::

## Comment un post-mortem se construit

Un post-mortem a trois parties, toutes sur l'incident : ce qu'il dit, que votre équipe rédige ensemble et que OneUptime conserve comme note de post-mortem de l'incident, en Markdown ; ses pièces jointes, comme des captures d'écran et des rapports ; et le fait qu'il soit ou non sur votre page de statut. Elles se trouvent sur la page **Post-mortem** de l'incident, sous **Investigation** dans son menu latéral. Ce qu'il dit se trouve sur la carte **Post-mortem**, avec ses commentaires et ses versions précédentes ; ses pièces jointes et la page de statut se trouvent sur la carte **Publication**, en dessous. Un post-mortem a aussi un statut, qui dit où il en est, et des propriétaires : ceux de l'incident.

```mermaid title="D'un incident résolu à un post-mortem publié"
flowchart TB
    R["L'incident est résolu"] --> A["OneUptime AI le rédige,<br/>quand les brouillons<br/>sont activés"]
    R --> W["Ou vous le commencez :<br/>vide, modèle ou IA"]
    A --> E["Votre équipe le rédige<br/>ensemble"]
    W --> E
    E --> P{"Publier sur la<br/>page de statut ?"}
    P -->|"Oui"| S["La page de statut<br/>l'affiche"]
    S --> N["Les abonnés sont<br/>prévenus une fois"]
    P -->|"Non"| K["Il reste dans votre équipe"]
```

## Rédiger un post-mortem

:::steps
### Ouvrir le post-mortem

Ouvrez l'incident, puis cliquez sur **Post-mortem** sous **Investigation** dans son menu latéral. La carte **Post-mortem** montre le **Statut** et les **Propriétaires** du post-mortem, puis, en dessous, les faits à partir desquels il est rédigé, relevés sur l'incident : sa **Gravité**, son début (**Démarrée**), ainsi que son **Délai de prise en compte** et son **Délai de résolution**. Tant que l'incident est encore ouvert, ces faits indiquent aussi depuis combien de temps il dure (**A duré**). Une fois l'incident résolu, ils n'affichent **A duré** que s'il a été rouvert puis de nouveau résolu, car sinon cette durée est égale au délai de résolution. **Ajouter des propriétaires**, à côté des propriétaires, fait d'une personne ou d'une équipe de votre projet un propriétaire de l'incident, sur place.

### Commencer à rédiger

Cliquez dans le post-mortem, sous les faits, et tapez. Sélectionnez des mots pour les mettre en forme : un menu au-dessus d'eux, ou en dessous sur un écran tactile, propose **Gras**, **Italique**, **Barré**, **Code** et **Lien**. Les titres, les listes, les listes de tâches, les tableaux et les citations sont des blocs. Tapez `/` pour ajouter un bloc : **Chronologie de l'incident** insère les changements d'état et les notes de l'incident sous forme de tableau, du plus ancien au plus récent, et **Sections du post-mortem** les sections auxquelles répond un post-mortem, du résumé aux enseignements tirés, chacune avec une ligne qui dit ce qu'on y met. Tant que le post-mortem est vide, **Commencer par**, en dessous, propose la même chose, ainsi qu'un modèle ou un brouillon de OneUptime AI : voir [Partir d'un modèle ou d'un brouillon de l'IA](#partir-dun-modèle-ou-dun-brouillon-de-lia).

Pour suivre un lien, cliquez dessus : une carte en dessous montre où il mène, et un clic sur l'adresse l'ouvre dans un nouvel onglet. À côté de l'adresse, **Modifier le lien** change sa destination et **Supprimer le lien** laisse ses mots en texte simple. Ctrl+clic (⌘+clic sur un Mac) ou un clic avec le bouton du milieu ouvre un lien aussitôt, tout comme Alt+Entrée (⌥↵ sur un Mac) avec le curseur dans le lien. Toute personne qui peut seulement lire le post-mortem ouvre un lien d'un clic.

### Le rédiger ensemble

Toutes les personnes qui ont le post-mortem ouvert peuvent le rédiger en même temps : chaque modification apparaît chez les autres au fil de la saisie, avec le curseur et le nom de son auteur. L'en-tête de la carte montre qui d'autre l'a ouvert, et si vos modifications sont conservées : **Enregistrement…**, puis **Enregistré**.

### Ajouter des images

Collez une capture d'écran à l'endroit voulu, ou faites-y glisser des images depuis votre ordinateur. Vous pouvez aussi saisir `/` et choisir **Importer une image**. Une image peut peser jusqu'à 10 Mo. Les autres la voient quelques secondes après son importation. Cliquez sur une image pour changer sa taille ou la retirer.

Toute personne qui peut lire le post-mortem voit ses images : votre équipe et, une fois que le post-mortem y est publié, les visiteurs de votre page de statut.

### Joindre des fichiers

Les rapports, les chronologies et les autres fichiers vont sur la carte **Publication**, sous le post-mortem : cliquez sur **Modifier la publication**, ajoutez-les sous **Pièces jointes du post-mortem**, puis cliquez sur **Enregistrer les modifications**.
:::

Il n'y a pas de bouton Enregistrer : chaque modification est conservée au fil de la saisie. La note de post-mortem de l'incident suit trois secondes après une pause dans la saisie, et au moins toutes les 20 secondes tant que la saisie continue, pour que la page de statut, OneUptime AI et l'API lisent ce que votre équipe a écrit. Les premiers mots font passer le statut du post-mortem de **Non démarré** à **Brouillon** : voir [Comment un post-mortem avance](#comment-un-post-mortem-avance).

Une session de modification se termine dès que personne n'a modifié le post-mortem depuis deux minutes. Une session qui l'a changé est consignée une fois dans le fil de l'incident, avec le post-mortem tel qu'il se lit alors, et publiée dans le canal Slack ou Microsoft Teams de l'incident s'il en a un. Elle est aussi conservée comme version : voir [Historique des versions](#historique-des-versions). Tant que le post-mortem n'est pas publié, aucun abonné de la page de statut n'en entend parler. The entry is one line with a link to the postmortem, rather than the postmortem itself.

Rédiger un post-mortem demande le rôle Propriétaire du projet, Administrateur du projet, Membre du projet, Administrateur des incidents ou Membre des incidents, ou un rôle personnalisé avec l'autorisation Edit Incident. Toute personne qui peut lire l'incident peut lire son post-mortem. Une personne qui ne peut pas le rédiger voit **Lecture seule** dans l'en-tête de la carte, et le post-mortem tel qu'il est rédigé.

Pour écrire sans rien d'autre à l'écran, cliquez sur **Plein écran**, le bouton carré à côté de **⋯** dans l'en-tête de la carte, ou dans le menu **⋯**. Le post-mortem remplit alors la fenêtre, sous une barre qui nomme l'incident et garde en vue qui d'autre l'a ouvert, si vos modifications sont conservées, les commentaires et le menu **⋯**. Sur un écran large, les commentaires restent à côté du post-mortem et défilent avec lui. Rien n'est rouvert à l'entrée ni à la sortie : les mots que vous lisiez restent où ils étaient, tout comme un commentaire en cours de rédaction. **Quitter le plein écran**, ou Échap, le ramène sur la page ; un Échap qui ferme un menu, une boîte de dialogue ou la liste `/` ne fait que cela. Toute personne qui peut lire le post-mortem peut le lire en plein écran.

## Commenter et mentionner des personnes

Discutez du post-mortem là où il est rédigé. **Commentaires**, à côté du post-mortem sur un écran large et en dessous sinon, liste les discussions ouvertes : celles sur les mots du post-mortem, dans l'ordre où ces mots apparaissent, puis celles sur l'ensemble du post-mortem. Ce panneau s'affiche tant que des discussions sont ouvertes, et le bouton de l'en-tête de la carte qui les compte, **Afficher les commentaires** ou **Masquer les commentaires**, l'affiche ou le masque.

À côté d'un long post-mortem, les commentaires défilent au fil de votre lecture : les discussions sur le texte affiché à l'écran apparaissent, avec un trait le long de leur bord. Si vous faites défiler les commentaires ou ouvrez une discussion, ils restent où ils sont jusqu'à ce que vous fassiez de nouveau défiler le post-mortem ; une réponse que vous rédigez reste visible jusqu'à ce que vous la publiiez. **3 discussions plus haut** et **4 discussions plus bas**, au-dessus et au-dessous de la liste, comptent les discussions ouvertes hors de vue, et un clic y mène.

- Pour commenter quelques mots, sélectionnez-les et cliquez sur **Commentaire** dans le menu au-dessus d'eux. Les mots restent surlignés tant que la discussion est ouverte : cliquez dessus pour ouvrir la discussion, ou cliquez sur la discussion pour les retrouver : ils apparaissent à l'écran et s'illuminent un instant.
- Pour commenter l'ensemble du post-mortem, cliquez sur **Commenter le post-mortem**, le bouton + en haut de **Commentaires**. Sur un post-mortem que personne n'a encore commenté, **Afficher les commentaires** ouvre **Commentaires** avec la zone de saisie du premier commentaire.
- **Réponse**, sous une discussion, permet d'y répondre, et **Résoudre**, la coche de son premier commentaire, la clôt. **Afficher les discussions résolues** liste celles qui sont closes, chacune avec la personne qui l'a résolue, et **Rouvrir**, là où se trouvait **Résoudre**, en rouvre une.
- Dans le menu **⋯** d'un commentaire, son auteur peut le **Modifier**, et son auteur, un Propriétaire du projet ou un Administrateur du projet peut le **Supprimer**. Supprimer le commentaire qui ouvre une discussion supprime aussi ses réponses.

Pour mentionner quelqu'un, tapez `@` et une partie de son nom, dans le post-mortem ou dans un commentaire, puis choisissez cette personne parmi celles du projet. Elle est prévenue par e-mail et par notification push, avec les mots qui entourent la mention et un lien vers le post-mortem, sauf si elle modifie son réglage **Mentionné dans un post-mortem** sous **Paramètres utilisateur → Paramètres de notification**, dans l'onglet **Incidents**.

- Un commentaire prévient les personnes qu'il mentionne en moins d'une minute, chacune une seule fois, même s'il est modifié ensuite.
- Le post-mortem les prévient une fois sa session de modification terminée : un nom tapé puis effacé ne prévient donc personne, et une personne qu'il mentionnait déjà n'est pas prévenue à nouveau. The message names the person who mentioned them, even when others edited the postmortem after them.
- Seuls les membres du projet qui peuvent lire l'incident sont prévenus, jamais la personne qui les a mentionnés.

Commenter demande le rôle Propriétaire du projet, Administrateur du projet, Membre du projet, Administrateur des incidents ou Membre des incidents, ou un rôle personnalisé avec l'autorisation correspondante sur les commentaires de post-mortem : Create Postmortem Comment pour commenter et répondre, Edit Postmortem Comment pour modifier vos propres commentaires et pour résoudre ou rouvrir des discussions, et Delete Postmortem Comment pour supprimer les vôtres. Lire les commentaires demande ce que demande la lecture de l'incident. Comme l'incident, les commentaires d'un incident privé ne sont visibles que de ses utilisateurs propriétaires, des membres de ses équipes propriétaires, des Administrateurs du projet et des Propriétaires du projet.

## Historique des versions

**Historique des versions**, dans le menu **⋯** de la carte **Post-mortem**, liste les versions précédentes du post-mortem, de la plus récente à la plus ancienne :

- une chaque fois que se termine une session de modification qui l'a changé, avec l'heure de sa fin et la dernière personne à l'avoir modifié ;
- une marquée **Avant son remplacement** chaque fois qu'un modèle, un brouillon de l'IA ou une restauration a remplacé son contenu ;
- celles que votre équipe a enregistrées. Pour en enregistrer une, tapez un nom au-dessus de **Enregistrer la version**, comme **Envoyé au client**, puis cliquez dessus : la version conserve le post-mortem tel qu'il se lit maintenant.

Cliquez sur une version pour la lire : **Modifications depuis** montre les lignes ajoutées et supprimées depuis, et **Tel qu'il était** montre la version telle qu'elle était. **Restaurer cette version** rétablit le post-mortem tel qu'il était alors, pour toutes les personnes qui le rédigent. Ce qu'il disait juste avant est d'abord conservé comme version, si bien qu'une restauration peut elle aussi être annulée.

Pour emporter le post-mortem ailleurs, ouvrez ce même menu **⋯** : **Copier au format Markdown** le copie tel qu'il se lit maintenant, **Télécharger au format Markdown** l'enregistre dans un fichier nommé d'après l'incident, comme `incident-42-postmortem.md`, et **Imprimer ou enregistrer en PDF** ouvre la boîte de dialogue d'impression de votre navigateur, où vous pouvez l'imprimer ou l'enregistrer en PDF. Seul le post-mortem est imprimé : le nom de l'incident et les faits à partir desquels il est rédigé, puis ce qu'il dit, sans ses commentaires. Imprimer la page depuis votre navigateur, avec Ctrl+P (⌘P sur un Mac), imprime la même chose. Toute personne qui peut lire le post-mortem peut faire les trois.

Enregistrer une version demande le rôle Propriétaire du projet, Administrateur du projet, Membre du projet, Administrateur des incidents ou Membre des incidents, ou un rôle personnalisé avec l'autorisation Create Postmortem Version, et en restaurer une demande aussi de pouvoir rédiger le post-mortem. Lire les versions demande ce que demande la lecture de l'incident. Une version ne change jamais, et seuls les Propriétaires du projet et les Administrateurs du projet peuvent en supprimer une, via l'API.

## Partir d'un modèle ou d'un brouillon de l'IA

**Appliquer le modèle** et **Générer avec l'IA** remplissent le post-mortem pour vous. Ils se trouvent dans le menu **⋯** de la carte **Post-mortem**, et dans **Commencer par**, sous le post-mortem, tant qu'il est vide : **Appliquer le modèle** dès que le projet a un modèle de post-mortem, et **Générer avec l'IA** tant que l'IA est activée pour le projet. Un post-mortem vide reçoit le modèle ou le brouillon aussitôt, pour toutes les personnes qui le rédigent : relisez-le et modifiez-le comme vos propres mots. Un post-mortem déjà rédigé demande d'abord, avec **Remplacer le post-mortem ?** : **Remplacer** remplace son contenu pour toutes les personnes qui le rédigent, et conserve l'ancien contenu dans son historique des versions, marqué **Avant son remplacement**, pour que vous puissiez le restaurer. Voir [Historique des versions](#historique-des-versions).

### Appliquer un modèle

**Appliquer le modèle** apparaît dès que le projet a un modèle de post-mortem. Vous les créez sous **Incidents → Paramètres → Modèles et notes → Modèles de post-mortem** : voir [Modèles de post-mortem](/docs/incidents/settings#modèles-de-post-mortem). Sur OneUptime Cloud, les modèles nécessitent le plan Growth.

Cliquez sur **Appliquer le modèle**, choisissez-en un sous **Sélectionner le modèle** dans la boîte de dialogue **Appliquer le modèle de post-mortem**, puis cliquez sur **Appliquer le modèle**. Un projet qui n'a qu'un modèle l'a déjà sélectionné.

### Le générer avec l'IA

Cliquez sur **Générer avec l'IA**. La boîte de dialogue **Générer le post-mortem avec l'IA** propose un plan sous **Sélectionner le modèle** : **Standard Postmortem**, **Detailed Technical Postmortem** ou **Brief Postmortem**, puis vos propres modèles de post-mortem. **Template Preview** montre le plan, et vous pouvez le modifier avant de générer.

Cliquez sur **Générer avec l'IA** en bas de la boîte de dialogue. OneUptime AI lit l'incident (sa description, sa cause racine et sa remédiation, sa chronologie d'états, ses notes publiques et privées, les messages de son canal Slack ou Microsoft Teams, et ce qui s'est dit pendant [ses appels](/docs/workspace-connections/video-calls#transcriptions-des-appels)) et rédige le post-mortem selon votre plan. Il s'insère comme le fait un modèle.

La génération demande que l'IA soit activée pour le projet, sous **Paramètres du projet → IA → Fonctionnalités IA**, et un fournisseur LLM : voir [Fournisseurs LLM](/docs/ai/llm-provider). Elle demande aussi le rôle Propriétaire du projet, Administrateur du projet, Membre du projet, Administrateur des incidents ou Membre des incidents, ou un rôle personnalisé avec l'autorisation Edit Incident : qui peut rédiger le post-mortem peut aussi le générer.

### Laisser OneUptime AI le rédiger quand un incident est résolu

Avec **Rédiger un post-mortem quand un incident est résolu** activé, OneUptime AI rédige le post-mortem chaque fois qu'un incident est résolu, l'enregistre comme note et le publie dans le fil de l'incident pour que votre équipe le relise. L'interrupteur se trouve sous **Incidents → IA → Paramètres**, et il est activé pour les nouveaux projets.

- Il ne remplace jamais une note déjà rédigée.
- Il n'écrit jamais dans un post-mortem déjà publié, où le brouillon atteindrait la page de statut sans relecture.
- Si votre équipe rédige ou publie le post-mortem pendant que le brouillon se prépare, le post-mortem reste tel quel. Le brouillon est conservé dans son [historique des versions](#historique-des-versions) sous le nom **Draft by OneUptime AI**, à lire ou à restaurer, et le fil de l'incident le signale.
- Il demande que l'IA soit activée pour le projet, et s'arrête pour la journée dès que le projet atteint ses limites quotidiennes d'IA. Voir [Post-mortem automatique](/docs/ai/ai-sre#post-mortem-automatique).
- Quand la transcription de l'appel de l'incident est encore en route au moment où l'incident est résolu, il attend que OneUptime AI la lise, pour que le brouillon reprenne ce qui s'est dit pendant l'appel : jusqu'à six heures pendant que le fournisseur prépare la transcription. Voir [Enregistrer et transcrire chaque appel](/docs/workspace-connections/video-calls#enregistrer-et-transcrire-chaque-appel).

#### Choisir quels incidents reçoivent un brouillon, et son modèle

Sans règle, chaque incident résolu reçoit un brouillon, selon le plan standard de OneUptime AI. Les **Règles de post-mortem**, sous **Plus de paramètres** sur la même page, changent cela :

- Une règle cible **Tous les incidents**, ou **Uniquement les incidents qui correspondent aux conditions** sur les moniteurs, sévérités, labels, labels de moniteur, titre et description, comme une règle IA.
- Ses **Modèles** sont les modèles de post-mortem que le brouillon peut suivre. Sans aucun, le brouillon suit le plan standard ; avec un, ce modèle ; avec plusieurs, celui qui, selon OneUptime AI, convient le mieux à l'incident. La publication du brouillon dans le fil nomme le modèle qu'il a suivi.
- Son **Fournisseur LLM**, sous **Plus de champs**, est le fournisseur avec lequel OneUptime AI écrit le brouillon et choisit son modèle. Si aucun n'est choisi, c'est le fournisseur par défaut du projet, sinon le fournisseur global. La publication du brouillon dans le fil nomme le fournisseur choisi par une règle, ou celui utilisé à la place, et pourquoi. Voir [Quel fournisseur LLM une règle utilise](/docs/ai/ai-sre#quel-fournisseur-llm-une-règle-utilise).
- La première règle activée qui correspond à l'incident décide, en partant du haut de la liste : faites glisser une règle pour changer sa place. Un incident auquel aucune règle ne correspond ne reçoit pas de brouillon, et aucun incident n'en reçoit tant que les règles ne peuvent pas être lues.
- **Rédiger un post-mortem quand un incident est résolu** reste le seul interrupteur qui désactive les brouillons. Les règles ne décident que des brouillons que OneUptime AI rédige de lui-même : **Générer avec l'IA** propose tous les plans, quoi qu'elles disent.
- Créer, modifier et réordonner des règles demande le rôle Propriétaire du projet ou Administrateur du projet. Sur OneUptime Cloud, les modèles nécessitent le plan Growth : en dessous, les règles décident toujours quels incidents reçoivent un brouillon, et chaque brouillon suit le plan standard.

## Le publier sur votre page de statut

Un post-mortem publié est la dernière mise à jour de l'incident pour vos clients : la page de statut affiche la note, mise en évidence dans la chronologie de l'incident, avec ses pièces jointes à télécharger. Tant qu'il est publié, ce que votre équipe écrit atteint aussi la page de statut, quelques secondes après une pause dans la saisie.

:::steps
### Cliquer sur Modifier la publication

Sur la carte **Publication**, sous le post-mortem, cliquez sur **Modifier la publication**. La boîte de dialogue demande tout sur une seule page : **Pièces jointes du post-mortem**, puis **Publier sur la page de statut**, désactivé au départ, si bien que le post-mortem reste au sein de votre équipe.

### Activer Publier sur la page de statut

Activez **Publier sur la page de statut**. Deux champs de plus apparaissent : **Notifier les abonnés**, activé, et **Post-mortem publié le**, réglé sur maintenant.

### Décider qui est prévenu, et quand il s'affiche

Désactivez **Notifier les abonnés** pour publier sans prévenir les abonnés. Modifiez **Post-mortem publié le** pour afficher une autre heure à côté du post-mortem.

### Le publier

Cliquez sur **Enregistrer les modifications**. La carte affiche maintenant **Post-mortem visible sur la page de statut ?**, **Notifier les abonnés**, **Statut de notification de l'abonné** et **Post-mortem publié le**.
:::

Ce qui décide si les clients le voient, et s'ils en sont informés :

- **L'incident doit être sur la page de statut.** Une page de statut n'affiche un post-mortem que sur un incident qu'elle affiche : **Visible sur la page de statut** activé, et l'incident non privé.
- **La note doit dire quelque chose.** Un post-mortem publié avec une note vide n'est pas affiché, et personne n'est prévenu.
- **Les abonnés sont prévenus une seule fois**, la première fois que la page de statut affiche le post-mortem. L'enregistrer à nouveau, ou le modifier pendant qu'il est publié, met à jour la page sans prévenir personne. Le retirer puis le publier à nouveau les prévient à nouveau. Un post-mortem publié pendant que son incident est masqué est envoyé quand l'incident est rendu visible.
- **Notifier les abonnés est lu au moment où la notification part.** L'activer après la publication du post-mortem n'envoie rien.

**Statut de notification de l'abonné** indique si la notification est partie, et propose **Réessayer** en cas d'échec. Voir [Le post-mortem](/docs/status-pages/subscribers#le-post-mortem) pour chaque cas, et [Réessayer et renvoyer](/docs/status-pages/subscribers#réessayer-et-renvoyer).

**Post-mortem publié le** est aussi le moment où le post-mortem compte comme publié pour la mesure **Délai du post-mortem** : voir [Mesures prêtes à l'emploi](/docs/incidents/settings#mesures-prêtes-à-lemploi).

## Suivre où en est chaque post-mortem

Le post-mortem de chaque incident est dans l'un des statuts de post-mortem du projet, affiché sous **Statut** en haut de sa carte **Post-mortem**. Un nouveau projet en a quatre. Un post-mortem en **Non démarré** ou en **Brouillon** reste à faire ; un post-mortem en **Achevé** ou en **Pas nécessaire**, non :

| Statut | Ce qu'il signifie | Reste à faire |
| --- | --- | --- |
| **Non démarré** | Personne n'a encore rédigé ce post-mortem. | Oui |
| **Brouillon** | Le post-mortem est en cours de rédaction. | Oui |
| **Achevé** | Le post-mortem est rédigé et terminé. | Non |
| **Pas nécessaire** | Cet incident n'a pas besoin de post-mortem. | Non |

### Comment un post-mortem avance

OneUptime fait avancer un post-mortem de lui-même à trois moments :

- Le post-mortem d'un nouvel incident commence en **Non démarré**, ou en **Brouillon** quand l'incident est déclaré avec une note, ou en **Achevé** quand cette note est publiée en même temps.
- La première note d'un post-mortem en **Non démarré** le fait passer en **Brouillon**, que quelqu'un la rédige, applique un modèle ou que OneUptime AI la rédige.
- Le publier sur la page de statut le fait passer en **Achevé**, sauf s'il est déjà terminé.

Il ne revient jamais en arrière : vider la note, ou retirer le post-mortem de la page de statut, laisse son statut où il est. Un statut que quelqu'un choisit dans le même enregistrement l'emporte toujours.

### Le déplacer vous-même

Cliquez sur le statut, sur la page **Post-mortem** de l'incident ou sur sa ligne de la liste des post-mortems, et choisissez-en un sous **Déplacer le post-mortem vers**. Le post-mortem est déplacé aussitôt. Déplacer un post-mortem demande les rôles qui le rédigent, et toute personne qui peut lire l'incident voit où en est son post-mortem.

### Adapter les statuts à votre équipe

Si votre processus a une étape à lui, comme une relecture, ajoutez-lui un statut. Ouvrez **Incidents → Paramètres → Modèles et notes → Statuts de post-mortem**, cliquez sur **Créer : Statut du post-mortem** et donnez-lui un nom, comme **En relecture**, une couleur et une description. Un nouveau statut se place juste au-dessus de **Achevé** ; faites glisser un statut pour changer sa position. Sur OneUptime Cloud, ajouter ou modifier un statut nécessite l'offre **Growth** ou supérieure.

La position d'un statut détermine ce qu'il vaut, affiché sous **Compte comme** : au-dessus de **Brouillon**, **Non démarré** ; à partir de **Brouillon** et en dessous, **En cours** ; à partir de **Achevé** et en dessous, **Terminé**, et il ne reste plus à faire. **En relecture**, entre les deux, reste à faire ; **Pas nécessaire**, sous **Achevé**, non.

**Non démarré**, **Brouillon** et **Achevé** sont intégrés, puisque OneUptime y place les post-mortems : vous pouvez les renommer et changer leur couleur, mais pas les supprimer ni les archiver, et ils gardent leur ordre. Archivez un statut que vous n'utilisez plus depuis le menu **⋯** de sa ligne : personne ne peut plus y déplacer un post-mortem, les post-mortems qui s'y trouvent y restent jusqu'à ce que quelqu'un les déplace, et la liste filtre toujours par ce statut. **Statuts de post-mortem archivés**, replié sous le tableau, les liste, avec **Désarchiver** pour en faire revenir un. Créer, modifier et supprimer des statuts demande le rôle Propriétaire du projet, Administrateur du projet ou Administrateur des incidents, ou un rôle personnalisé avec l'autorisation correspondante sur les statuts de post-mortem.

## Voir tous les post-mortems

**Incidents → Post-mortems** liste le post-mortem de chaque incident du projet, le plus récent en premier, avec les colonnes **Incident**, **Titre**, **Statut du post-mortem**, **Gravité**, **Propriétaires** et **Déclaré**. **Voir** sur une ligne ouvre la page **Post-mortem** de l'incident.

Au-dessus de la liste, une tuile par statut compte les post-mortems qui s'y trouvent. Cliquez sur une tuile pour ne lister que ceux-là, et cliquez de nouveau pour les lister tous.

Filtrez la liste avec les puces au-dessus : **Propriétaire**, une personne ou une équipe ; **Gravité** ; **Statut du post-mortem** ; **État de l'incident** ; **Étiquettes** ; et **Ressources affectées**. Pour voir les post-mortems qu'une équipe doit encore pour vos incidents les plus graves, choisissez l'équipe sous **Propriétaire**, la gravité sous **Gravité**, et **Non démarré** et **Brouillon** sous **Statut du post-mortem**. Les filtres sont gardés dans l'adresse de la page : vous pouvez donc mettre la liste en favori ou la partager.

Pour en modifier plusieurs à la fois, sélectionnez-les et ouvrez **Actions groupées** : **Modifier le statut du post-mortem** les place tous dans un même statut, comme **Pas nécessaire** pour les incidents qui n'en ont pas besoin, et **Ajouter un propriétaire** et **Retirer un propriétaire** changent leurs propriétaires.

## Suivre les actions à mener

Les actions à mener d'un post-mortem sont ce que votre équipe va faire pour que l'incident ne se reproduise pas. Chacune est un enregistrement sur l'incident, avec un propriétaire, une priorité, une date d'échéance et un statut, pour qu'aucune ne reste une simple ligne de la note à laquelle personne ne donne suite. La carte **Actions à mener** se trouve sous la carte **Post-mortem**, sur la page **Post-mortem** de l'incident.

- Pour en ajouter une, saisissez-la sur la ligne sous la liste et cliquez sur **Ajouter une action**.
- Pour donner un propriétaire à une action, choisissez **M'attribuer** ou **Attribuer à quelqu'un d'autre** dans son menu **⋯**.
- Pour donner une date d'échéance à une action, choisissez **Modifier l'action** dans son menu **⋯** et renseignez sa **Date d'échéance**. Une action ouverte dont la date d'échéance est dépassée indique en rouge qu'elle est en retard.
- Pour indiquer lesquelles comptent le plus, réglez leur **Priorité** dans la même fenêtre : **Élevé**, **Moyen** ou **Faible**. Elle est facultative.
- Pour indiquer où le travail est suivi, par exemple dans un ticket Jira ou ServiceNow, mettez son adresse dans **Lien**, dans la même fenêtre. L'action l'affiche alors sous forme de lien, qui s'ouvre dans un nouvel onglet. [Un flux de travail peut le remplir](#garder-jira-ou-servicenow-à-jour).
- Pour en clôturer une, cochez sa case une fois qu'elle est faite. **Marquer comme « Ne sera pas faite »** dans son menu **⋯** la clôture quand l'équipe décide de ne pas la faire, et **Rouvrir** la rouvre. Chaque action clôturée indique qui l'a clôturée et quand.

La carte indique combien sont faites, sans compter celles marquées **Ne sera pas faite**. L'ajout, la clôture et la réattribution d'une action sont consignés dans le fil de l'incident.

### Suivre les actions listées dans votre note

Le brouillon de OneUptime AI et chaque modèle de post-mortem se terminent par une section d'actions à mener : une liste de cases à cocher, ou un tableau avec les colonnes `Owner`, `Priority` et `Due Date`. Quand la note en contient une, la carte nomme les points que l'incident ne suit pas encore, avec un bouton pour tous les suivre. Chacun devient une action :

- une case cochée est enregistrée comme faite ;
- une échéance que la note écrit sous forme de date, comme 2026-11-20, devient sa date d'échéance, dans votre fuseau horaire ;
- une priorité `High`, `Medium` ou `Low` devient sa priorité, et le premier lien qu'elle contient devient son lien ;
- un point déjà suivi, reconnu à son titre, est laissé de côté, si bien que suivre à nouveau n'ajoute rien.

Le titre de la section peut être `Action Items`, `Follow-ups`, `Next Steps` ou `How We Prevent It`, ou les mêmes mots dans une autre des langues du tableau de bord.

### Transformer une action en pull request, en test ou en moniteur

Chaque action ouverte peut devenir ce qu'elle demande, depuis son menu **⋯** :

| Action | Ce qui se passe |
| --- | --- |
| **Ouvrir une pull request avec l'IA** | OneUptime AI fait la modification dans un dépôt que vous choisissez et ouvre une pull request à relire. L'incident et son post-mortem accompagnent la demande. |
| **Écrire un test avec l'IA** | OneUptime AI écrit un test qui aurait détecté l'incident, dans le framework de test du dépôt, et ouvre une pull request qui le contient. |
| **Créer un moniteur** | **Créer un moniteur** s'ouvre avec le nom de l'action. Une fois le moniteur créé, l'action le nomme et est faite. |

L'action montre ensuite ce qu'elle est devenue : l'étape de sa tâche, comme **Tâche en cours** ou **Pull request ouverte**, avec un lien vers la tâche dans [Code](/docs/ai/ai-agent), et sa pull request ; ou le moniteur. Quand la pull request est fusionnée, l'action est faite d'elle-même, et le fil de l'incident l'indique.

Les deux actions d'IA demandent que l'IA soit activée pour le projet et un dépôt dans lequel OneUptime AI peut travailler. Sans dépôt connecté, le menu propose **Connecter un dépôt** à la place. Les lancer demande ce que demande une requête dans Code, ainsi que l'autorisation de modifier l'action.

Pour un incident privé, la tâche et sa pull request ne sont lues que par ceux qui peuvent lire l'incident. La demande ne nomme l'incident que par son numéro et demande à OneUptime AI de le laisser hors de la pull request, que lit toute personne ayant accès au dépôt.

### Voir toutes les actions à mener

**Incidents → Actions à mener** liste les actions à mener de tous les post-mortems du projet, l'échéance la plus proche en premier, avec pour chacune son incident, son propriétaire, sa priorité, sa date d'échéance, son statut et son lien. Cliquez sur la colonne **Priorité** pour faire remonter les plus importantes. Filtrez la liste par **Statut**, **Propriétaire**, **Priorité** et **Date d'échéance**, et **Voir** sur une ligne ouvre la page **Post-mortem** de l'incident.

Lire les actions à mener demande ce que demande la lecture de l'incident. Les ajouter, les modifier et les supprimer demande le rôle Propriétaire du projet, Administrateur du projet, Membre du projet, Administrateur des incidents ou Membre des incidents, ou un rôle personnalisé avec l'autorisation correspondante sur les actions à mener. Comme l'incident, les actions à mener d'un incident privé ne sont visibles que de ses utilisateurs propriétaires, des membres de ses équipes propriétaires, des Administrateurs du projet et des Propriétaires du projet.

### Garder Jira ou ServiceNow à jour

Si votre équipe suit son travail dans un autre outil, un [flux de travail](/docs/workflows/index) y ouvre un ticket pour chaque action et inscrit l'adresse du ticket dans son **Lien**. OneUptime n'a pas de synchronisation intégrée : rien n'en sort tant qu'un flux de travail que vous activez ne l'envoie pas.

Pour Jira, partez de deux modèles, sous **Jira** dans la boîte de dialogue **Créer un flux de travail** :

- **Create a Jira issue when a postmortem action item is added** crée un ticket pour chaque nouvelle action.
- **Close the postmortem action item when its Jira issue is done** clôture l'action dans OneUptime quand le travail est terminé dans Jira.

[Modèles pour les actions à mener](/docs/integrations/jira#modèles-pour-les-actions-à-mener) indique ce qu'il faut à chacun.

Pour ServiceNow, ou tout autre outil doté d'une API, construisez le flux de travail avec trois blocs :

1. Le déclencheur **À la création : Action de post-mortem**. Sous **Champs à transmettre**, cliquez sur **Ajouter un champ** et choisissez ce dont le ticket a besoin, comme **Description** et **Priorité**.
2. Un bloc **Appel d'API POST (JSON)** qui crée le ticket, comme [ServiceNow](/docs/integrations/servicenow#créer-lenregistrement) le montre pour un incident. Réglez son **Identifiant** sur `create-ticket`.
3. Un bloc **Mettre à jour : Action de post-mortem (un seul)** qui réécrit l'adresse du ticket. Réglez sa **Requête** sur `{"_id": "{{local.components.incident-postmortem-action-item-on-create-1.returnValues.model._id}}"}`, et ses **Données (objet JSON)** sur :

   ```json
   {
     "link": "https://your-instance.service-now.com/incident.do?sys_id={{local.components.create-ticket.returnValues.response-body.result.sys_id}}"
   }
   ```

Pour clôturer l'action depuis l'autre outil, faites-lui appeler un second flux de travail avec un déclencheur **Webhook**, qui retrouve l'action par son `link`, comme le fait le second modèle Jira.

Aucun flux de travail ne démarre pour les actions à mener d'un incident privé : elles restent donc dans OneUptime.

## Post-mortems des épisodes

Un épisode d'incidents a lui aussi une page **Post-mortem**, sous **Investigation** : un seul compte rendu pour chaque incident de l'épisode. Cliquez sur **Modifier le post-mortem** pour le rédiger, et sur **Enregistrer les modifications** pour l'enregistrer : le post-mortem d'un épisode se rédige dans une boîte de dialogue, pas à plusieurs, et n'a ni commentaires ni historique des versions. **Appliquer le modèle** et **Générer avec l'IA**, sur sa carte, ouvrent cette boîte de dialogue avec le post-mortem rempli, à relire et modifier avant de l'enregistrer, et l'IA lit l'épisode et ses incidents membres.

Le post-mortem d'un épisode se limite à la note : il n'a pas de pièces jointes, et aucune page de statut ne l'affiche. OneUptime AI n'en rédige pas de lui-même quand un épisode est résolu. Le générer demande le rôle Propriétaire du projet, Administrateur du projet, Membre du projet, Administrateur des incidents ou Membre des incidents, ou un rôle personnalisé avec l'autorisation Edit Incident Episode. Il n'a pas de statut non plus, et la liste des post-mortems ne l'inclut pas.

Les alertes et les événements de maintenance n'ont pas de post-mortem.

## Via l'API

Un post-mortem est un ensemble de champs de l'incident, lus et écrits via `/api/incident` comme le reste de l'incident :

| Champ | Ce que c'est |
| --- | --- |
| `postmortemNote` | Ce que dit le post-mortem, en Markdown, tel que votre équipe l'a écrit en dernier. |
| `showPostmortemOnStatusPage` | Si le post-mortem est publié sur vos pages de statut. Vaut `false` au départ. |
| `notifySubscribersOnPostmortemPublished` | Si les abonnés sont prévenus lors de sa publication. Vaut `true` au départ. |
| `postmortemPostedAt` | L'heure que la page de statut affiche à côté. |
| `postmortemStatusId` | Le statut du post-mortem : l'un des statuts du projet, sous `/api/incident-postmortem-status`. |

Une `postmortemNote` écrite via l'API est fusionnée dans le post-mortem que votre équipe rédige : chaque éditeur ouvert l'affiche aussitôt, et les modifications qui ne sont pas encore dans la note sont conservées. Le fil de l'incident la consigne aussitôt.

Écrire `showPostmortemOnStatusPage` à `true` sur une `postmortemNote` rédigée publie le post-mortem, comme le fait **Modifier la publication**. Cela fait aussi passer le post-mortem en **Achevé**, sauf si la même écriture définit `postmortemStatusId`.

Les commentaires d'un post-mortem sont des enregistrements à part entière, sous `/api/incident-postmortem-comment` : chacun avec son `incidentId`, sa `note`, le `threadId` du commentaire auquel il répond, le `quotedText` sur lequel il a été laissé, les `mentionedUserIds` qu'il prévient et, sur le commentaire qui ouvre une discussion, `isResolved`. Ses versions se trouvent sous `/api/incident-postmortem-version` : chacune avec ses `incidentId`, `markdown`, `name` et `kind` (`Saved`, `EditingSession` ou `BeforeReplace`). Une version que vous créez conserve le post-mortem tel qu'il se lit à ce moment-là, quel que soit le `markdown` que vous envoyez.

Les actions à mener d'un post-mortem sont des enregistrements à part entière, sous `/api/incident-postmortem-action-item` : chacune avec ses `incidentId`, `title`, `description`, `ownerUserId`, `priority` (`High`, `Medium` ou `Low`), `dueDate`, `link` (une adresse `http` ou `https`) et `status` (`Open`, `Done` ou `WontDo`). Des flux de travail peuvent démarrer quand l'une d'elles est créée, modifiée ou supprimée. Un flux de travail peut aussi remplir ces champs.

## Dépannage

:::details Le post-mortem indique Hors ligne ou Non enregistré
**Hors ligne** signifie que la page a perdu sa connexion à OneUptime. Continuez à écrire : vos modifications restent sur la page et sont envoyées dès que la connexion revient : la page indique alors de nouveau **Enregistré**. **Non enregistré** signifie que OneUptime n'a pas conservé vos dernières modifications : vous ne pouvez plus modifier le post-mortem, ou il est trop volumineux pour être conservé, et son info-bulle indique de quel cas il s'agit. Avant de quitter la page, copiez ce que vous avez écrit avec **Copier au format Markdown**. Un post-mortem trop volumineux pour être conservé s'enregistre de nouveau dès que vous en supprimez une partie.
:::

:::details Appliquer le modèle n'est pas sur la carte
Le projet n'a pas encore de modèle de post-mortem, ou votre rôle ne peut pas les lire. Créez-en un sous **Incidents → Paramètres → Modèles et notes → Modèles de post-mortem**. Sur OneUptime Cloud, les modèles nécessitent le plan Growth.
:::

:::details Générer avec l'IA indique que l'IA est désactivée, ou que vous n'avez pas l'autorisation
Activez l'IA sous **Paramètres du projet → IA → Fonctionnalités IA**. La génération demande le rôle Propriétaire du projet, Administrateur du projet, Membre du projet, Administrateur des incidents ou Membre des incidents, ou un rôle personnalisé avec l'autorisation Edit Incident.
:::

:::details Le post-mortem n'est pas sur la page de statut
Vérifiez trois choses : **Publier sur la page de statut** est activé, la note n'est pas vide, et l'incident est affiché sur la page de statut (**Visible sur la page de statut** activé, et non privé).
:::

:::details Les abonnés n'ont pas été prévenus du post-mortem
**Notifier les abonnés** était désactivé lors de la publication, ou l'incident est masqué : il est alors envoyé dès que l'incident est rendu visible. **Statut de notification de l'abonné** sur la carte indique lequel.
:::

:::details Aucun brouillon de l'IA n'est apparu à la résolution de l'incident
L'incident avait déjà une note, le post-mortem était déjà publié, aucune règle de post-mortem ne lui correspondait, ou **Rédiger un post-mortem quand un incident est résolu** est désactivé. L'IA doit être activée pour le projet, et le projet ne doit pas avoir atteint ses limites quotidiennes d'IA. Quand la transcription de l'appel de l'incident est en route, le brouillon arrive une fois que OneUptime AI l'a lue.
:::

:::details Le statut d'un post-mortem n'a pas bougé quand sa note a été rédigée
Seul un post-mortem en **Non démarré**, ou dans un de vos statuts au-dessus de **Brouillon**, avance de lui-même, à sa première note. Un post-mortem en cours ou terminé reste où il est, tout comme un statut que quelqu'un a choisi dans le même enregistrement. Déplacez-le vous-même depuis son statut : voir [Le déplacer vous-même](#le-déplacer-vous-même).
:::

## Étapes suivantes

:::cards
- [Vue d'ensemble des incidents](/docs/incidents/index): Les autres pages de l'incident, de la déclaration à la résolution.
- [Paramètres et automatisation des incidents](/docs/incidents/settings): Les modèles de post-mortem et la mesure du délai du post-mortem.
- [Abonnés et annonces](/docs/status-pages/subscribers): Tout ce qu'une page de statut dit à ses abonnés.
- [AI SRE](/docs/ai/ai-sre): Ce que OneUptime AI fait de lui-même après un incident.
:::
