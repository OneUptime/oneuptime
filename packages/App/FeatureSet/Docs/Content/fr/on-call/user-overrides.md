# Remplacements d'utilisateur

Pendant l'absence de quelqu'un, un remplacement d'utilisateur envoie les alertes qui le joindraient à la personne qui le remplace, pour une durée fixée. Si personne n'est désigné pour remplacer, il lui fait passer son tour à la place : chacun de ses tours dans un planning d'astreinte revient à la personne suivante de la rotation. Utilisez-en un pour des vacances, un arrêt maladie ou un échange de permanence.

:::cards
- [Comment un remplacement change une alerte](#comment-un-remplacement-change-une-alerte): Qui est alerté à la place, et quand.
- [Ajouter un remplacement](#ajouter-un-remplacement): Qui est absent, qui remplace, à partir de quand et jusqu'à quand.
- [Modifier un remplacement](#modifier-un-remplacement): Changer qui remplace, ou quand il commence et se termine.
- [Terminer un remplacement plus tôt](#terminer-un-remplacement-plus-tôt): Faire revenir quelqu'un avant la fin de son remplacement.
- [Un planning, une politique ou toutes](#un-planning-une-politique-ou-toutes): Où ajouter un remplacement, et lequel l'emporte.
- [Autres façons d'en ajouter un](#autres-façons-den-ajouter-un): Depuis un planning, et depuis vos permanences à venir.
:::

## Comment un remplacement change une alerte

```mermaid title="Ce qu'un remplacement fait à une alerte"
flowchart TB
    page["Une règle alerte<br/>quelqu'un"] --> away{"Un remplacement<br/>est-il en vigueur ?"}
    away -->|"Non"| them["Cette personne<br/>est alertée"]
    away -->|"Oui"| cover{"Désigne-t-il<br/>qui remplace ?"}
    cover -->|"Oui"| covering["Le remplaçant est<br/>alerté à sa place"]
    cover -->|"Non"| skip["Cette personne<br/>est sautée"]
```

Tant qu'un remplacement est en vigueur, de son début à sa fin :

- Avec quelqu'un sous **Qui remplace ?**, cette personne reçoit toutes les alertes de la personne absente, de chaque planning, équipe et règle auxquels le remplacement s'applique. L'alerte la joint comme l'indique son « Comment me joindre ».
- Sans remplaçant, la personne est sautée. Dans un planning d'astreinte, chacun de ses tours passe à la personne suivante de la rotation qui n'est pas absente ; si tout le monde dans une couche est absent, les couches en dessous prennent le relais. Une règle qui la nomme directement, ou par une équipe, ne l'alerte pas non plus, sauf si le remplacement ne vaut que pour un planning, et l'exécution de la politique indique qu'elle est absente, et jusqu'à quand.
- Les remplacements ne s'enchaînent pas. Si le remplaçant est lui aussi absent, c'est quand même lui qui est alerté pour la personne qu'il remplace.
- Une personne invitée qui n'a pas encore rejoint le projet peut être choisie sous **Qui remplace ?**, mais rien ne l'alerte tant qu'elle n'a pas accepté son invitation, donc d'ici là la personne absente reste d'astreinte et continue d'être alertée. Le formulaire le dit dès que vous la choisissez, tout comme la ligne que reçoivent les canaux et le fil d'activité de la politique : « 🔁 Added an override on Payments: Ivy covers for @ana from Mon at 9:00 AM to Fri at 5:00 PM, but Ivy hasn't joined the project yet, so @ana is still paged until they do. » Quand un tour de la personne absente commence, ou que le remplacement commence pendant l'un d'eux, on lui dit qu'elle est d'astreinte, et pourquoi. Si Ivy rejoint le projet pendant ce tour, Ivy le reprend, et les deux personnes en sont informées.

Une fois le remplacement terminé, les alertes reviennent à la personne. La **Chronologie des astreintes**, les couches d'un planning et les flux de calendrier montrent tous qui a chaque permanence remplacée.

## Ajouter un remplacement

:::steps
### Ouvrir les remplacements

Pour remplacer quelqu'un sur un planning, ouvrez la page **Remplacements** de ce planning et cliquez sur **Ajouter un remplacement**. Pour le remplacer dans toutes les politiques d'astreinte, allez dans **Astreinte → Plannings → Remplacements d'utilisateur** ; pour le remplacer dans une seule politique, allez sur la page **Remplacements d'utilisateur** de cette politique, sous **Avancé**. Là, cliquez sur **Ajouter : Remplacement d'utilisateur**.

### Indiquer où il s'applique

Sur la page d'un planning, **S'applique à** est d'abord réglé sur **Ce planning** : le remplacement change la personne d'astreinte sur ce planning, quelles que soient les politiques qui l'utilisent, et ne touche à aucun autre planning. Choisissez **Toutes les politiques** pour quelqu'un qui est totalement absent ou, pour les alertes d'une seule politique, l'une de celles qui utilisent le planning. Une page **Remplacements d'utilisateur** ne demande rien : ses remplacements valent pour toutes les politiques, ou pour celle dont vous avez ouvert la page.

### Indiquer qui est absent

**Qui est absent ?** commence avec vous, car déclarer sa propre absence est le cas le plus courant. Choisissez quelqu'un d'autre pour organiser son remplacement.

### Indiquer qui remplace

Laissez **Qui remplace ?** sur **Personne suivante de la rotation** pour passer ses tours, ou choisissez le collègue qui prend toutes ses alertes. La personne absente n'est pas proposée.

### Fixer les horaires

**Commence** vaut maintenant, sauf si vous choisissez une autre heure. Réglez **Se termine** sur le moment de son retour : il doit venir après le début. Cliquez sur **Ajouter : Remplacement d'utilisateur**.
:::

Chaque remplacement est une ligne : **Absent**, **Remplacé par**, **Commence** et **Se termine**, filtrable par début et par fin. **Remplacé par** affiche **Personne suivante de la rotation** pour un saut. La page **Remplacements** d'un planning liste tous les remplacements qui y changent la personne d'astreinte, et **S'applique à** indique pour quel planning ou quelle politique chacun vaut, et ce qu'il change d'autre.

## Modifier un remplacement

Cliquez sur **Modifier** sur la ligne d'un remplacement, sur la page **Remplacements** d'un planning, sur l'une ou l'autre page **Remplacements d'utilisateur**, ou dans la liste des remplacements d'utilisateur de la page **Couches** d'un planning. Le formulaire s'ouvre avec le remplacement tel qu'il a été enregistré : modifiez-le, puis cliquez sur **Enregistrer les modifications**.

- **Qui remplace ?** peut changer jusqu'à la fin du remplacement. Remettez **Personne suivante de la rotation** pour sauter plutôt la personne.
- **Commence** peut être déplacé jusqu'au début du remplacement, puis reste tel quel. **Se termine** peut être déplacé jusqu'à la fin du remplacement : pour l'arrêter maintenant, utilisez **Terminer maintenant**. Aucun des deux ne peut être déplacé dans le passé.
- **Qui est absent ?** ne peut pas changer, et l'endroit où le remplacement s'applique non plus. Pour changer l'un ou l'autre, ajoutez un nouveau remplacement.

Un remplacement terminé ne peut plus être modifié : son **Modifier** est verrouillé et dit pourquoi. L'application mobile OneUptime modifie les remplacements selon les mêmes règles.

## Terminer un remplacement plus tôt

Pour faire revenir quelqu'un avant la fin de son remplacement, cliquez sur **Terminer maintenant** : dans le menu de la ligne du remplacement, sur la page **Remplacements** d'un planning ou sur l'une ou l'autre page **Remplacements d'utilisateur**, à côté de lui dans la liste des remplacements d'utilisateur de la page **Couches** d'un planning, ou sous **Se termine** dans son formulaire de modification. Il demande d'abord confirmation et dit ce que devient le temps restant : la personne qui remplace cesse de remplacer, ou ses tours cessent d'être passés, et ses alertes lui reviennent dès lors. Le remplacement se termine alors aussitôt.

**Terminer maintenant** n'est proposé que pendant qu'un remplacement est en cours : un remplacement qui n'a pas encore commencé n'a rien à terminer, supprimez-le plutôt. L'application mobile termine de la même façon un remplacement en cours.

## Un planning, une politique ou toutes

| Ajouté sous | Carte | S'applique à |
| --- | --- | --- |
| **Remplacements** d'un planning | **Remplacements** | Ce planning seulement, quelles que soient les politiques qui l'utilisent |
| **Astreinte → Plannings → Remplacements d'utilisateur** | **Remplacements d'utilisateur globaux** | Toutes les politiques d'astreinte du projet, sur tous les plannings |
| **Remplacements d'utilisateur** d'une politique | **Remplacements d'utilisateurs de la politique d'astreinte** | Cette politique seulement, sur tous les plannings qu'elle utilise |

Un remplacement sur un planning reste attaché à ce planning : toute politique qui utilise ce planning, maintenant ou plus tard, suit le remplacement. Il ne change que la personne d'astreinte sur ce planning, si bien qu'une règle qui nomme la personne absente directement, ou par une équipe, continue de l'alerter. Pour remplacer quelqu'un sur une seule permanence d'un seul planning, ajoutez le remplacement sur ce planning : le remplacement propre à une politique change tous les plannings que la politique utilise.

Deux remplacements pour la même personne ne peuvent pas se chevaucher sur le même planning, ni sur la même politique, ni quand les deux sont globaux. Le formulaire, et **Passer son tour jusqu'au…** dans les couches d'un planning, le signalent à côté des heures dès qu'elles sont choisies, avec **Modifier ce remplacement** pour modifier plutôt celui-là. L'un peut se terminer quand le suivant commence.

Un remplacement plus ciblé peut chevaucher un remplacement plus large, et c'est le plus ciblé qui est utilisé tant que les deux s'appliquent : d'abord celui du planning, puis, pour une alerte venant d'une politique, celui de cette politique, puis un remplacement global. Le formulaire le signale. Une alerte envoyée sans politique, depuis un flux de travail ou depuis le chat, ne suit les remplacements d'aucune politique.

Les remplacements qui se chevauchaient avant cette règle restent tels quels. Les deux sont marqués **Chevauchement**, qui indique lequel est utilisé : celui qui désigne un remplaçant plutôt qu'un saut, puis celui qui commence en premier, puis celui ajouté en premier. L'un comme l'autre peut toujours être raccourci, ou terminé avec **Terminer maintenant** : seule une modification qui ajoute du temps est soumise à la règle.

## Autres façons d'en ajouter un

- Depuis un planning : sur la page **Couches** d'un planning, dépliez une couche et cliquez sur **Passer son tour jusqu'au…** à côté d'une personne. Le même formulaire s'ouvre pour ce planning, avec elle absente et la rotation qui remplace. Voir [Quand quelqu'un est absent](/docs/on-call/schedules#quand-quelquun-est-absent).
- Depuis vos permanences à venir : **Trouver un remplaçant** sur l'une de vos permanences, sous **Paramètres utilisateur → Profil et calendrier → Flux de calendrier**, ouvre le formulaire sur le planning de cette permanence, avec vous absent pour ses horaires, si bien qu'il ne reste que **Qui remplace ?**. Voir [Permanences à venir et remplacement](/docs/on-call/calendar-feeds#permanences-à-venir-et-remplacement).

Quand quelqu'un quitte le projet, chaque remplacement qui le nomme et qui n'est pas encore terminé est supprimé, d'un côté comme de l'autre.

## Qui peut ajouter des remplacements

**Propriétaire du projet**, **Administrateur du projet**, **Membre du projet**, **Administrateur des astreintes** et **Membre des astreintes** peuvent ajouter, modifier et supprimer des remplacements ; **Lecteur** et **Lecteur des astreintes** peuvent les voir. Dans un rôle personnalisé, les permissions sont **Create On-Call Policy User Override**, **Edit On-Call Policy User Override**, **Delete On-Call Policy User Override** et **Read On-Call Policy User Override**. Sur la **Chronologie des astreintes**, seules les personnes qui peuvent lire les remplacements voient quelle permanence est remplacée.

Un remplacement sur un planning ou sur une politique en suit la portée. Donnez à une équipe **Membre des astreintes** limité à ce qu'elle possède, ou à son étiquette, et ses membres ajoutent, modifient et suppriment des remplacements sur ces seuls plannings et politiques. Un remplacement global s'applique à toutes les politiques, celles d'une autre équipe comprises, si bien que l'ajouter, le modifier ou le supprimer demande la permission des remplacements sur tout le projet. Avec une permission plus étroite, **Ajouter : Remplacement d'utilisateur**, **Modifier**, **Terminer maintenant** et **Supprimer** dans **Astreinte → Plannings → Remplacements d'utilisateur** sont verrouillés et disent pourquoi. La page **Remplacements** d'un planning, **Passer son tour jusqu'au…** dans ses couches, **Trouver un remplaçant** sur vos permanences à venir et le remplacement dans l'application mobile ne proposent que ce sur quoi vous pouvez ajouter des remplacements : le planning ou les politiques qui l'utilisent. Là où vous ne pouvez en ajouter sur aucun d'entre eux, ils sont verrouillés et disent pourquoi. Il en va de même pour l'API : un remplacement sans `onCallDutyPolicyScheduleId` ni `onCallDutyPolicyId` est refusé pour une permission limitée à des étiquettes ou à ce qu'une équipe possède.

Pour qu'une équipe organise les remplacements entre ses propres membres seulement, donnez-lui **Manage On-Call Policy User Overrides for Own Team**, directement ou par un rôle personnalisé. Ses membres n'ajoutent, ne modifient et ne suppriment alors des remplacements que si la personne absente et la personne qui remplace sont chacune dans l'une de leurs équipes qui a reçu cette permission ; leurs autres équipes ne comptent pas. **Qui est absent ?** et **Qui remplace ?** ne listent que les membres de ces équipes et disent pourquoi, et **Modifier**, **Terminer maintenant** et **Supprimer** sont verrouillés, en disant pourquoi, sur un remplacement qui nomme quelqu'un d'autre. **Passer son tour jusqu'au…** dans les couches d'un planning est verrouillé à côté de toute autre personne, en disant pourquoi, et l'application mobile liste et verrouille de la même façon. Pour voir les remplacements, il leur faut toujours **Read On-Call Policy User Override**, ou un rôle qui la donne, comme **Lecteur des astreintes**. L'API, Terraform et l'application mobile suivent la même règle ; une clé d'API, qui n'est dans aucune équipe, n'atteint personne avec elle. Quelqu'un qui détient aussi **Membre des astreintes**, ou une autre permission qui atteint tout le monde, n'est pas limité par elle.

Sur OneUptime Cloud, les remplacements d'utilisateur nécessitent l'offre **Growth**.

## API

Les remplacements d'utilisateur sont la ressource `/api/on-call-duty-policy-user-override` :

| Champ | Ce qu'il contient |
| --- | --- |
| `overrideUserId` | La personne absente. Obligatoire. |
| `routeAlertsToUserId` | La personne qui remplace. Omettez-le pour sauter la personne à la place. |
| `startsAt`, `endsAt` | Quand le remplacement commence et se termine. Les deux sont obligatoires, et la fin vient après le début. |
| `onCallDutyPolicyScheduleId` | Le planning auquel il s'applique, quelles que soient les politiques qui l'utilisent. Indiquez un planning ou une politique, pas les deux. |
| `onCallDutyPolicyId` | La politique à laquelle il s'applique. Omettez à la fois le planning et la politique pour un remplacement global. |

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-user-override \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "overrideUserId": "<away-user-id>",
      "routeAlertsToUserId": "<cover-user-id>",
      "startsAt": "2026-12-22T09:00:00Z",
      "endsAt": "2027-01-05T09:00:00Z"
    }
  }'
```

Un remplacement dont la personne absente et le remplaçant sont la même personne est refusé, tout comme un remplacement qui se termine avant de commencer, ou qui indique à la fois un planning et une politique. Il en va de même d'un remplacement qui en chevauche un autre de la même personne sur le même planning, sur la même politique, ou quand les deux sont globaux : le refus nomme celui qu'il chevauche.

Un remplacement sur un planning n'a pas de `onCallDutyPolicyId`, tout comme un remplacement global. Pour ne lister que les remplacements globaux, demandez ceux qui n'ont ni `onCallDutyPolicyId` ni `onCallDutyPolicyScheduleId`.

Pour modifier un remplacement, envoyez `PUT /api/on-call-duty-policy-user-override/<override-id>` avec les champs à changer dans `data` : `routeAlertsToUserId` (`null` pour passer plutôt ses tours), `startsAt` et `endsAt`. `overrideUserId`, `onCallDutyPolicyScheduleId` et `onCallDutyPolicyId` ne peuvent pas changer. Un remplacement terminé ne peut pas être modifié, ni le début d'un remplacement déjà commencé, et une heure modifiée ne peut pas être déplacée dans le passé.

Pour terminer un remplacement en cours, envoyez `POST /api/on-call-duty-policy-user-override/<override-id>/end-now`. Il se termine selon l'horloge du serveur, et la réponse donne son nouveau `endsAt`. Un remplacement qui n'a pas encore commencé, ou qui est déjà terminé, est refusé.

## Dépannage

:::details La personne en congé a quand même été alertée
Vérifiez où le remplacement s'applique. Un remplacement pour un planning ne couvre que les permanences de la personne sur ce planning, et un remplacement sur la page **Remplacements d'utilisateur** d'une politique ne couvre que cette politique, si bien que les autres l'alertent encore : ajoutez le remplacement sous **Astreinte → Plannings → Remplacements d'utilisateur** pour remplacer la personne partout. Vérifiez aussi **Commence** et **Se termine** : les horaires sont affichés dans votre fuseau horaire.
:::

:::details Remplacer quelqu'un sur un planning a aussi changé un autre planning
Le remplacement était sur une politique, ou global : dans les deux cas, il change tous les plannings qu'il atteint. Supprimez-le, ou terminez-le avec **Terminer maintenant**, et ajoutez-en un sur la page **Remplacements** du planning, où **S'applique à** est d'abord réglé sur **Ce planning**.
:::

:::details Le remplaçant n'a pas été alerté non plus
Il est joint par son « Comment me joindre » et ses méthodes vérifiées. Cherchez-le dans **Astreinte → Disponibilité**, et consultez l'exécution dans les **Journaux d'exécution** de la politique.
:::

:::details Je ne peux pas ajouter de remplacement
Il faut l'un des rôles ci-dessus, et sur OneUptime Cloud l'offre **Growth**. Un remplacement global demande le rôle sur tout le projet : si le rôle de votre équipe est limité à ce qu'elle possède ou à certaines étiquettes, ajoutez le remplacement sur la page **Remplacements** du planning, ou sur la page **Remplacements d'utilisateur** de la politique elle-même. **Passer son tour jusqu'au…**, **Trouver un remplaçant** et l'application mobile ne proposent alors que le planning et les politiques sur lesquels vous pouvez ajouter des remplacements, et sont verrouillés là où vous ne pouvez en ajouter sur aucun d'entre eux.
:::

:::details Un remplacement ne peut pas être enregistré, car il en chevauche un autre
La personne a déjà un remplacement à certaines de ces heures : sur le même planning, sur la même politique, ou un remplacement global quand celui-ci est global aussi. Cliquez sur **Modifier ce remplacement** sous **Se termine** pour modifier plutôt celui-là, ou choisissez des heures qui ne le chevauchent pas.
:::

## Étapes suivantes

:::cards
- [Plannings d'astreinte](/docs/on-call/schedules): Rotations, couches, et sauter quelqu'un dans une couche.
- [Chronologie des astreintes](/docs/on-call/schedule-timeline): Voir chaque permanence remplacée, sur tous les plannings.
- [Flux de calendrier](/docs/on-call/calendar-feeds): Trouver un remplaçant pour l'une de vos propres permanences.
:::
