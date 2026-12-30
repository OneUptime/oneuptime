# Comment me joindre

Vos règles d'astreinte décident comment une alerte vous parvient : quelles méthodes de notification OneUptime essaie, et combien de temps après le début de l'alerte. Chaque type d'alerte a ses propres règles, un ensemble par gravité, si bien qu'un incident critique peut vous appeler tout de suite tandis qu'une alerte de faible gravité attend un e-mail. Vous les réglez dans **Paramètres utilisateur → Comment me joindre**.

> [!NOTE]
> Ces règles n'appartiennent qu'à vous. Les **Règles d'astreinte** de **Incidents → Règles** et de **Alertes → Règles** sont autre chose : elles décident quelles politiques d'astreinte un nouvel incident ou une nouvelle alerte exécute.

:::cards
- [Comment une alerte vous parvient](#comment-une-alerte-vous-parvient): Vos règles pour une alerte, étape par étape.
- [Une seule séquence pour tout](#une-seule-séquence-pour-tout): Les étapes que chaque appel essaie, réglées une fois.
- [Les règles de départ](#les-règles-de-départ): Ce que chaque méthode vérifiée ajoute, et comment l'alléger.
- [Ajouter une règle](#ajouter-une-règle): Une méthode et un délai pour une gravité.
- [Règles push](#règles-push): Passer outre le mode silencieux, et répéter jusqu'à la prise en compte.
:::

## Comment une alerte vous parvient

Une politique d'astreinte vous alerte quand l'une de ses règles d'escalade vous nomme, nomme une équipe dont vous faites partie, ou un planning dans lequel vous êtes d'astreinte. OneUptime parcourt alors vos règles pour ce type d'alerte et sa gravité : chaque règle se déclenche sur sa propre méthode une fois son délai écoulé depuis le début de l'alerte. Prendre en compte l'incident ou l'alerte, depuis n'importe quel message ou dans OneUptime, arrête chaque règle qui ne s'est pas encore déclenchée.

```mermaid title="Une alerte critique, trois règles, jusqu'à la prise en compte"
flowchart TB
    page["Un incident critique<br/>vous alerte"] --> first["Tout de suite :<br/>notification push"]
    first --> second["Après 5 minutes :<br/>SMS"]
    second --> third["Après 10 minutes :<br/>appel téléphonique"]
    ack["Vous prenez en compte"] -.->|"arrête le reste"| third
```

La plupart des messages peuvent prendre en compte l'alerte : les e-mails, les SMS et les messages WhatsApp, Telegram, Slack, Microsoft Teams et Mattermost contiennent un lien de prise en compte, et un appel vous demande d'appuyer sur 1. Si vous ne pouvez pas prendre une alerte, les mêmes messages vous permettent de l'escalader, et un appel vous demande d'appuyer sur 2 : la politique alerte tout de suite son niveau suivant, et vous n'êtes plus alerté à ce sujet. Voir [Escalader une alerte](/docs/on-call/escalation-rules#escalader-une-alerte). Chaque alerte reçue figure dans **Paramètres utilisateur → Alertes d'astreinte et appels → Journaux d'astreinte**, où **Voir la chronologie** montre chaque message envoyé et ce qu'il est devenu, tel que son journal de notification le dit : **Livrés** pour un SMS que son opérateur a livré, **Lu** pour un message WhatsApp que vous avez ouvert, et **Appel en cours** tant qu'un appel sonne encore.

Pendant une tempête d'alertes, votre projet peut retenir les SMS et les appels dès que vous en avez reçu autant qu'il l'autorise, et vous envoyer un seul résumé à leur place : voir [Limiter les SMS et les appels pendant une tempête d'alertes](/docs/on-call/policies#limiter-les-sms-et-les-appels-pendant-une-tempête-dalertes).

### Ce que dit un appel

Un appel dit de qui il vient, ce qui s'est passé, sa gravité et son numéro, puis ce que fait chaque touche, et enfin le titre. Vous pouvez appuyer sur une touche à tout moment, même pendant que l'appel parle encore. Si vous n'appuyez sur aucune, l'appel répète une fois les détails et les touches, attend 10 secondes et raccroche, et l'alerte reste non prise en compte :

```text
This is a call from Acme Production.
A new Critical Incident has been created: I N C 42.
Press 1 to acknowledge, or 2 to escalate.
Checkout API is down for customers in Europe.
(5 seconds)
A new Critical Incident has been created: I N C 42.
Checkout API is down for customers in Europe.
Press 1 to acknowledge, or 2 to escalate.
(10 seconds)
You did not press a key, so this incident is not acknowledged. Good bye.
```

Si vous appuyez sur une touche que l'appel n'a pas proposée, comme 3, # ou *, l'appel dit « That key does nothing. » et vous redemande une touche. Il le fait au plus deux fois, autant de fois qu'il énonce les touches quand vous n'appuyez sur aucune ; ensuite, une mauvaise touche met fin à l'appel et l'alerte reste non prise en compte. Les touches 1 et 2 fonctionnent comme toujours. Un appel passé par votre propre [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) propose aussi la touche 3, qui résout ce dont parle l'alerte.

L'appel nomme votre projet. Un appel qui ne concerne aucun projet, comme un code de vérification, nomme OneUptime, ou le nom que porte votre installation auto-hébergée. Un titre de plus d'environ 100 caractères est coupé après un mot entier, et OneUptime conserve le titre complet. Les lettres d'un numéro comme `INC-42` sont prononcées une à une, pour que la voix ne les lise jamais comme un mot.

Un Propriétaire du projet ou un Administrateur du projet peut choisir ce que disent les appels à la place du titre, dans **Message des appels**, replié sous **Plus de paramètres** sur **Paramètres du projet → Notifications → Canaux de notification**. Un message peut dire `{{title}}`, `{{severity}}`, `{{resourcesAffected}}`, `{{state}}`, `{{number}}` et `{{description}}` de l'incident ou de l'alerte : avec `{{severity}} on {{resourcesAffected}}. {{title}}.`, l'appel ci-dessus dit « Critical Incident on Checkout API, payments-db. Checkout API is down for customers in Europe. » après les touches, puis de nouveau avec elles. Le reste de l'appel, de qui il vient jusqu'aux touches et à l'au revoir, reste celui de OneUptime, dans la langue de l'appel ; le message est dit tel que vous l'écrivez. Une phrase qui nomme quelque chose que l'incident ou l'alerte n'a pas, comme une description, est ignorée, et s'il ne reste rien à dire, l'appel dit le titre. Un appel dit jusqu'à 150 caractères du message et 100 d'une même valeur, coupés après un mot entier, et laisse de côté les adresses web. La carte montre l'appel pour un incident d'exemple pendant que vous écrivez. Dans l'API, le message est le champ `callMessageTemplate` du projet.

Un appel est dans la langue dans laquelle vous utilisez OneUptime quand le compte Twilio par lequel il passe parle avec l'une des voix de OneUptime : tout ce qu'il dit, y compris les réponses à vos touches, avec une voix de votre langue, une voix de femme si la voix du compte est une voix de femme, et une voix d'homme si c'est une voix d'homme. Les touches restent les mêmes : 1 pour prendre en compte, 2 pour escalader. Un appel passé par un compte qui garde sa voix par défaut est en anglais, tout comme un appel vers quelqu'un qui utilise OneUptime en persan, qu'aucune voix ne parle : voir [La voix avec laquelle parlent les appels](/docs/self-hosted/twilio-integration#la-voix-avec-laquelle-parlent-les-appels).

L'appel qui vérifie votre numéro de téléphone est lui aussi dans votre langue : il dit son code chiffre par chiffre, avec une pause entre les chiffres, trois fois. Le SMS qui contient votre code de vérification est lui aussi dans votre langue, avec le code à la fin en chiffres simples, et tient en un seul SMS quelle que soit votre langue. Un appel passé par la [Passerelle SMS et appels](/docs/self-hosted/sms-and-call-gateway) propre à votre installation reçoit ses mots dans votre langue, et la passerelle choisit la voix.

## Une seule séquence pour tout

**Paramètres utilisateur → Comment me joindre** s'ouvre sur votre séquence : des étapes numérotées que chaque appel essaie tour à tour, pour les incidents, les alertes et les épisodes de toute gravité. Chaque étape est un moment, par exemple tout de suite ou après 5 minutes, avec les méthodes qui partent ensemble à ce moment-là. Une étape suivante ne part que si personne n'a encore pris l'appel en compte.

:::steps
### Ajouter un moyen de vous joindre

Cliquez sur **Ajouter** dans une étape pour envoyer l'une de vos méthodes vérifiées au moment de cette étape, ou sur **Ajouter une étape** pour commencer une nouvelle étape après la dernière. Un numéro ou une adresse qui attend encore son code apparaît sous **Pas encore vérifié**, avec **Vérifier**. Un numéro de SMS ou d'appel téléphonique qu'un administrateur a ajouté pour vous peut figurer dans une étape avant que vous ne le vérifiiez, marqué **Non vérifié**, si votre serveur le permet : voir [Les règles d'un coéquipier](#les-règles-dun-coéquipier). Sans quitter la page, **Ajouter votre téléphone** sous les étapes envoie un code à votre numéro, et une fois vérifié, le numéro vous alerte par SMS et par appel téléphonique ; **Utiliser ce navigateur** et **Obtenir l'application** ajoutent le push de la même façon.

### Choisir quand l'utiliser

Cliquez sur le moment d'une étape, par exemple **Tout de suite**, et choisissez-en un autre, jusqu'à une heure : toute l'étape se déplace. Une étape push indique aussi comment elle sonne et si elle se répète : voir [Règles push](#règles-push).

### Enregistrer

Cliquez sur **Enregistrer les modifications**, qui apparaît dès que quelque chose a changé. Les mêmes règles sont écrites dans chaque carte de chaque onglet : celles que vous ajouteriez à la main à chaque carte.
:::

**Tester vos appels**, au pied de la page, vous envoie un appel de test à travers elles. Sous **Gravité**, choisissez lesquelles tester : celles des incidents, des épisodes d'incident, des alertes ou des épisodes d'alerte d'une gravité.

Quand votre serveur ne peut pas envoyer d'e-mails, de SMS ou d'appels téléphoniques pour le moment, une étape de ce type est marquée **Non envoyé pour le moment**, et la page dit une seule fois qui peut le configurer.

Quand une gravité mérite autre chose, **Différent pour certaines gravités**, le bouton à côté du titre, ouvre les onglets et les cartes décrits plus bas. Une carte qui diffère de votre séquence est marquée **Diffère de la séquence**. La page s'ouvre toujours sur vos étapes et liste en dessous chaque carte qui diffère et ce qu'elle fait à la place. **Enregistrer les modifications** laisse ces cartes telles quelles ; **Utiliser cette séquence pour chaque gravité**, à la fin de cette liste, leur donne aussi votre séquence, après avoir nommé les cartes qui perdent leur différence. Une gravité que votre projet a archivée garde ses propres règles.

Une politique d'astreinte décide qui est appelé et quand vient son niveau suivant. La façon dont vous êtes joint est cette séquence, pour chaque politique qui vous appelle.

## Les quatre onglets

**Paramètres utilisateur → Comment me joindre** a un onglet par type d'alerte. Chaque onglet a une carte par gravité, nommée et colorée comme votre projet l'a définie :

| Onglet | Alertes pour | Cartes pour |
| --- | --- | --- |
| **Incidents** | Les incidents | Les gravités d'incident |
| **Épisodes d'incident** | Les épisodes qui regroupent des incidents | Les gravités d'incident |
| **Alertes** | Les alertes | Les gravités d'alerte |
| **Épisodes d'alerte** | Les épisodes qui regroupent des alertes | Les gravités d'alerte |

Un épisode vous alerte par ses propres politiques d'astreinte, indépendamment des incidents ou des alertes qu'il contient, c'est pourquoi ses règles ont leur propre onglet. L'adresse de la page nomme l'onglet ouvert, par exemple `/dashboard/{projectId}/user-settings/on-call-rules?type=alerts` ; les autres valeurs sont `incident-episodes` et `alert-episodes`, et sans `type` la page s'ouvre sur **Incidents**.

Une gravité que votre projet a archivée vient après les autres, marquée **Archivé**, tant que vous avez des règles pour elle : les incidents et les alertes qui l'ont encore vous préviennent selon ces règles. Vous pouvez les modifier ou les supprimer, mais pas en ajouter de nouvelles.

## Les règles de départ

Chaque méthode que vous vérifiez reçoit une règle sur chaque carte de chaque onglet, envoyée dès que vous êtes alerté. Votre e-mail de connexion les a depuis le jour de votre arrivée, pour qu'une alerte vous joigne toujours. Vérifiez un numéro de téléphone pour les SMS, et chaque alerte vous envoie aussi un SMS. Une gravité que vous avez désactivée exprès le reste. Quand votre projet a une séquence par défaut, une méthode que vous vérifiez la suit à la place : voir [La séquence par défaut](#la-séquence-par-défaut).

C'est un départ sûr, et en général trop. Réduisez-le à ce que chaque gravité mérite :

| Gravité | Un ensemble sensé |
| --- | --- |
| Critique | Push tout de suite, un appel après 5 minutes |
| Majeure | Push tout de suite, un SMS après 10 minutes |
| Mineure ou faible | Un e-mail tout de suite |

Vos propres règles n'ont pas d'heures calmes : gardez les faibles gravités sur l'e-mail, ou sur une règle push réglée sur **Standard**, pour qu'elles ne vous réveillent jamais. Pour que l'alerte d'une faible gravité attende les heures ouvrées pour tout le monde, réglez la règle d'astreinte qui la déclenche sur **Uniquement pendant les heures ouvrées** : voir [Règles d'astreinte](/docs/alerts/settings#règles-dastreinte).

## La séquence par défaut

Un projet peut avoir une séquence par défaut : la façon dont un membre est alerté dès qu'il vérifie un moyen de le joindre. Un Propriétaire du projet ou un Administrateur du projet la définit dans **Séquence par défaut pour les nouveaux membres**, repliée sous **Plus de paramètres** sur **Paramètres du projet → Notifications → Canaux de notification**, avec des canaux plutôt que les appareils de chacun : par exemple, un push tout de suite et un appel téléphonique au bout de 5 minutes.

Avec une séquence par défaut, une méthode que vous vérifiez reçoit une règle à chaque étape de son canal, sur chaque carte de chaque onglet, et un canal que la séquence laisse de côté n'en reçoit aucune. Les règles que vous avez déjà ne changent jamais, et une alerte qui ne trouve aucune règle se replie toujours sur vos méthodes vérifiées.

Pour la donner aux membres qui ont déjà des règles, un administrateur utilise **Appliquer la séquence par défaut** sur la page Disponibilité : voir [Appliquer la séquence par défaut](/docs/on-call/readiness#appliquer-la-séquence-par-défaut). Chacun d'eux reçoit un e-mail.

Pour la suivre vous-même, cliquez sur **Partir de la séquence par défaut**, à côté de **Différent pour certaines gravités**. Vos étapes deviennent celles de la séquence, avec vos propres méthodes vérifiées, ou un numéro marqué **Non vérifié** si votre serveur le permet : un moyen qui ne peut pas encore vous joindre est laissé de côté et nommé, et vous gardez vos propres étapes à sa place. Rien ne change tant que vous n'avez pas cliqué sur **Enregistrer les modifications**.

**Téléphone des personnes d'astreinte**, à côté, demande à toutes les personnes d'astreinte un numéro vérifié pour les SMS, les appels téléphoniques ou WhatsApp, ou un numéro de SMS ou d'appel téléphonique marqué **Non vérifié** si votre serveur le permet. Tant que vous n'en avez pas, cette page le dit au-dessus de **Ajouter votre téléphone**, et Disponibilité et Santé de la configuration vous nomment. Personne n'est bloqué.

## Ajouter une règle

:::steps
### Ouvrir la carte

Allez dans **Paramètres utilisateur → Comment me joindre**, ouvrez l'onglet du type d'alerte et trouvez la carte de la gravité.

### Choisir la méthode

Cliquez sur **Ajouter une règle de notification**. Dans **Méthode de notification**, choisissez l'une de vos méthodes vérifiées ; une méthode que vous n'avez pas vérifiée n'est pas proposée, sauf un numéro de SMS ou d'appel téléphonique ajouté par un administrateur, si votre serveur le permet, qui affiche **Ajouté par l'administrateur · Actif (Non vérifié)** sous son nom.

### Choisir le son d'un push

Pour un téléphone, choisissez **Notification push** : **Alerte critique** ou **Standard**. Pour tout appareil push, choisissez **Répéter jusqu'à la prise en compte**. Voir [Règles push](#règles-push).

### Fixer le délai

Choisissez **Me notifier après** : **Immédiatement**, **5 minutes**, **10 minutes**, **15 minutes**, **30 minutes** ou **1 heure**. Cliquez ensuite sur **Ajouter une règle de notification** dans la boîte de dialogue.
:::

La carte liste ses règles dans l'ordre de leur délai, avec **Méthode de notification** et **Notifier après** pour chacune.

## Modifier ou supprimer une règle

- **Modifier** dans la ligne d'une règle change son délai. Pour envoyer une règle vers une autre méthode, supprimez-la et ajoutez-en une nouvelle.
- Sur une règle push, cliquez sur l'étiquette sous la méthode pour passer de **Alerte critique** à **Standard**, ou pour changer la fréquence de répétition. C'est enregistré aussitôt.
- **Supprimer** demande d'abord une confirmation, et indique si la gravité se retrouve sans règle. Une gravité sans règle se rabat sur vos méthodes vérifiées ; voir [Quand une gravité n'a pas de règle](#quand-une-gravité-na-pas-de-règle).

## Règles push

Une règle qui alerte un téléphone indique comment son push sonne :

| Choix | Ce que fait le téléphone |
| --- | --- |
| **Alerte critique** | Sonne même quand le téléphone est en silencieux ou en Ne pas déranger, une fois Critical On-Call Alerts activé dans l'application OneUptime On-Call. Une nouvelle règle de téléphone commence ici. |
| **Standard** | Suit les réglages de son, de silencieux et de Ne pas déranger du téléphone. |

Une règle push, pour un téléphone ou un navigateur, peut aussi renvoyer son push jusqu'à ce que quelqu'un prenne en compte : **Ne pas répéter**, par défaut, ou **Chaque minute**, **Toutes les 2 minutes**, **Toutes les 3 minutes**, **Toutes les 5 minutes**, **Toutes les 10 minutes**, **Toutes les 15 minutes** ou **Toutes les 30 minutes**. Elle se répète jusqu'à 10 fois de plus, et s'arrête dès que l'incident, l'alerte ou l'épisode est pris en compte. Une alerte qui continue après une prise en compte, comme une nouvelle alerte, se répète jusqu'à ce qu'une personne qu'elle a alertée réponde ou que l'incident, l'alerte ou l'épisode soit résolu : [Quand plusieurs politiques alertent](/docs/on-call/policies#quand-plusieurs-politiques-alertent) les liste. Voir [Alertes d'astreinte critiques](/docs/self-hosted/push-notifications#alertes-dastreinte-critiques-outrepasser-le-mode-silencieux).

## Quand une gravité n'a pas de règle

Une gravité que votre projet ajoute plus tard reçoit des règles en quelques minutes, faites à partir des choix que vous avez déjà faits sur cet onglet : les mêmes méthodes, après les mêmes délais, et un push qui sonne et se répète de la même façon. Si vous n'aviez aucune règle sur cet onglet, elle reçoit votre e-mail vérifié, tout de suite. Quand votre projet a une séquence par défaut, votre e-mail la suit à la place : voir [La séquence par défaut](#la-séquence-par-défaut).

Une alerte qui ne trouve toujours pas de règle est quand même envoyée à vos méthodes vérifiées, et vous recevez un e-mail à ce sujet ; voir [Quand aucune règle ne correspond](/docs/notifications/index#quand-aucune-règle-ne-correspond).

:::details Désactiver une gravité exprès
L'API peut enregistrer une règle de désinscription, avec `isOptOut` activé et sans méthode : vous n'êtes alors pas du tout alerté pour ce type d'alerte et cette gravité, et rien ne prend le relais. La ligne affiche **Muet : notifications désactivées pour cette règle**, et la supprimer réactive les alertes. Tant que vous ne l'avez pas supprimée, une méthode que vous vérifiez plus tard n'y reçoit aucune règle. Une gravité ajoutée plus tard est aussi muette quand chaque règle que vous avez sur cet onglet est une désinscription.
:::

:::details Désactiver le repli pour tout un projet
Un Propriétaire du projet, ou une personne disposant de **Manage Billing**, peut définir `disableOnCallNotificationFallback` du projet via l'API. Une alerte qui ne trouve pas de règle n'est alors pas livrée, et son journal indique que l'utilisateur doit ajouter des règles dans **Paramètres utilisateur → Comment me joindre**.
:::

## Les règles d'un coéquipier

Les Propriétaires du projet et les Administrateurs du projet peuvent voir et modifier la même page pour toute personne du projet : dans **Utilisateurs**, ils ouvrent la personne, puis **Comment me joindre** dans la section **Astreinte**. **Disponibilité**, juste à côté, montre si chaque gravité la joint. Quand quelqu'un d'autre ajoute, modifie ou supprime vos règles, vous recevez un e-mail à ce sujet, et chaque changement figure dans le journal d'audit du projet.

Ils peuvent aussi ajouter un numéro de SMS ou d'appel téléphonique pour quelqu'un, dans **Méthodes de notification**, juste à côté. Seul son propriétaire peut le vérifier, mais l'admin d'un serveur auto-hébergé peut laisser un appel le joindre avant : voir [Vérifier les numéros de téléphone des membres de l'équipe](/docs/self-hosted/twilio-integration#5-vérifier-les-numéros-de-téléphone-des-membres-de-léquipe). Le numéro peut alors figurer dans une étape sans attendre, marqué **Non vérifié** là où il est choisi et dans son étape, et dès que son propriétaire le vérifie, la marque disparaît et les étapes qui le nomment restent telles quelles. Avec ce réglage désactivé, comme il l'est toujours sur OneUptime Cloud, un appel ne joint un numéro qu'une fois vérifié, et une étape qui nomme encore un numéro non vérifié est marquée **Non vérifié** elle aussi, avec la raison pour laquelle elle n'est pas envoyée.

## Dépannage

:::details Mon téléphone est resté silencieux pour une alerte critique
Vérifiez que le push de la règle est **Alerte critique** et non **Standard**, et que **Alertes critiques** est activé pour le téléphone dans **Paramètres utilisateur → Méthodes de notification**, onglet **Notifications push**.
:::

:::details Je suis alerté deux fois pour chaque incident
Chaque méthode vérifiée a une règle pour chaque gravité, envoyée tout de suite. Supprimez les règles dont vous ne voulez pas, ou donnez-leur un délai. Un incident dans un épisode peut vous alerter une fois pour l'incident et une fois pour l'épisode, par deux politiques.
:::

:::details J'ai reçu un e-mail alors que ma règle dit SMS
L'alerte n'a trouvé aucune règle pour son type ou sa gravité, et s'est rabattue sur vos méthodes gratuites : ajoutez la règle sur le bon onglet et la bonne carte. Ou l'e-mail était une nouvelle sur un élément dont vous êtes propriétaire, qui suit les **Paramètres de notification**, pas vos règles. Vos **Journaux d'astreinte** ne listent que les alertes.
:::

## Étapes suivantes

:::cards
- [Méthodes de notification](/docs/notifications/notification-methods): Ajoutez et vérifiez les méthodes vers lesquelles pointent vos règles.
- [Règles d'escalade](/docs/on-call/escalation-rules): Comment une politique d'astreinte alerte les personnes, niveau par niveau.
- [Notifications push](/docs/self-hosted/push-notifications): Alertes critiques, sons d'alarme et répétitions sur les téléphones.
- [Comment OneUptime vous joint](/docs/notifications/index): Comment les méthodes, les règles et les paramètres s'articulent.
:::
