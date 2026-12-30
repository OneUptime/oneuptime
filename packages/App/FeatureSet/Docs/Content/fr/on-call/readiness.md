# Disponibilité et rapports

La disponibilité répond à une question avant qu'un incident ne le fasse : si quelque chose se déclenchait maintenant, chaque personne que vos politiques d'astreinte alertent serait-elle vraiment jointe ? Elle liste chaque intervenant du projet, indique qui est prêt et qui ne l'est pas, et vous permet de rappeler aux gens de terminer leur configuration. Le rapport **Temps d'astreinte de l'utilisateur** montre ensuite combien de temps chaque personne a été d'astreinte.

:::cards
- [Comment un statut est déterminé](#comment-un-statut-est-déterminé): Prêt, À configurer ou Injoignable, et pourquoi.
- [La page Disponibilité](#la-page-disponibilité): Chaque intervenant du projet, dans une seule liste.
- [Rappeler aux gens de terminer leur configuration](#rappeler-aux-gens-de-terminer-leur-configuration): Un e-mail qui nomme ce qui manque.
- [Appliquer la séquence par défaut](#appliquer-la-séquence-par-défaut): La séquence par défaut du projet, pour les personnes que vous choisissez.
- [Temps d'astreinte de l'utilisateur](#temps-dastreinte-de-lutilisateur): Combien de temps chaque personne a été d'astreinte.
:::

## Comment un statut est déterminé

```mermaid title="Comment le statut d'un intervenant est déterminé"
flowchart TB
    who["Quelqu'un qu'une<br/>politique peut alerter"] --> member{"Membre du<br/>projet ?"}
    member -->|"Non"| unreachable["Injoignable"]
    member -->|"Oui"| usable{"Une méthode vérifiée<br/>sur un canal activé ?"}
    usable -->|"Non"| unreachable
    usable -->|"Oui"| delivered{"Leurs dernières alertes<br/>ont-elles été livrées ?"}
    delivered -->|"Sur aucune méthode"| unreachable
    delivered -->|"Pas sur une méthode"| setup
    delivered -->|"Oui"| rules{"Une règle qui fonctionne<br/>pour chaque gravité ?"}
    rules -->|"Non"| setup["À configurer"]
    rules -->|"Oui"| ready["Prêt"]
```

Un intervenant est toute personne qu'une politique d'astreinte peut alerter : une personne nommée dans une règle d'escalade, un membre d'une équipe qu'une règle alerte, quelqu'un dans une couche d'un planning qu'une règle alerte, et le remplaçant d'un remplacement d'utilisateur qui n'est pas terminé. Un planning qu'aucune politique n'alerte n'ajoute personne.

| Statut | Ce qu'il signifie |
| --- | --- |
| **Prêt** | La personne a une méthode vérifiée sur un canal que le projet a activé, et une règle qui fonctionne pour chaque gravité, sur chaque onglet de son « Comment me joindre ». |
| **À configurer** | La personne est joignable, mais certaines gravités n'ont aucune règle qui fonctionne, ou les dernières alertes envoyées à l'une de ses méthodes n'ont pas été livrées. La ligne compte ces lacunes, ou indique **Non livré**. |
| **Injoignable** | Rien ne la joint : aucune méthode vérifiée, chaque méthode vérifiée est sur un canal que le projet a désactivé ou ses dernières alertes n'ont pas été livrées, ou elle n'est pas membre du projet. |

Une lacune est une gravité sans règle, sur l'onglet des incidents, des épisodes d'incidents, des alertes ou des épisodes d'alertes. Une gravité est aussi une lacune tant qu'aucune de ses règles ne peut alerter la personne : chacune passe par un canal désactivé, ou va à un appareil qui ne reçoit plus de notifications. **Couverture**, sur sa ligne, nomme alors le canal et dit qui peut l'activer. Une telle règle à côté d'une autre qui fonctionne n'est pas une lacune. Une règle qui désactive volontairement une gravité n'est pas une lacune. Une alerte qui tombe sur une lacune joint quand même la personne sur ses méthodes vérifiées, sauf si le projet a désactivé ce repli : voir [Quand aucune règle ne correspond](/docs/notifications/index#quand-aucune-règle-ne-correspond).

La disponibilité regarde aussi ce que sont devenues les dernières alertes envoyées à chaque numéro SMS et WhatsApp. Quand les 3 dernières des 30 derniers jours ont toutes échoué pour une raison qui tient au numéro, comme l'erreur Twilio 30003 (le téléphone est éteint ou hors de portée), 30005 (le numéro est inconnu) ou 21610 (la personne a répondu STOP), ce numéro ne compte plus comme un moyen de la joindre. **Couverture** sur sa ligne le marque **Non livré**, et indique pourquoi, avec le code d'erreur. Les alertes lui sont toujours envoyées, et la prochaine qui est livrée le fait de nouveau compter. Un échec qui ne tient pas au numéro, comme un échec de votre compte Twilio, ne compte pas. Les appels et les notifications push ne sont pas jugés de cette façon.

Les adresses e-mail sont jugées de la même façon, d'après les e-mails qui ont rebondi. Quand les 3 derniers envoyés à une adresse au cours des 30 derniers jours ont tous rebondi pour une raison qui tient à l'adresse, comme l'erreur SMTP 550 5.1.1 (la boîte aux lettres n'existe pas) ou 550 5.2.1 (la boîte aux lettres est désactivée), cette adresse ne compte plus comme un moyen de joindre la personne, et **Couverture** la marque **Non livré**, avec le code d'erreur. Les alertes lui sont toujours envoyées, et la prochaine qui ne rebondit pas la fait de nouveau compter. Un rebond pour une autre raison, comme un e-mail refusé comme spam, ne compte pas. Seul le service de messagerie propre au serveur signale les rebonds, une fois configuré pour cela : voir [Lire les rebonds et les plaintes pour spam](/docs/emails/email-providers#lire-les-rebonds-et-les-plaintes-pour-spam). Un e-mail envoyé par le serveur SMTP propre d'un projet n'est jamais signalé, il compte donc comme livré.

Quand le projet demande un moyen téléphonique à toutes les personnes d'astreinte, sous **Téléphone des personnes d'astreinte**, un intervenant sans numéro vérifié pour les SMS, les appels téléphoniques ou WhatsApp est aussi marqué **Aucun moyen téléphonique**, quel que soit son statut, et Santé de la configuration le nomme. Personne n'est bloqué : une alerte le joint toujours sur les méthodes qu'il a.

Là où un serveur auto-hébergé joint déjà, avant qu'il ne soit vérifié, un numéro de SMS ou d'appel téléphonique ajouté par un administrateur, Disponibilité compte ce numéro comme une méthode vérifiée, et **Appliquer la séquence par défaut** aussi : voir [Vérifier les numéros de téléphone des membres de l'équipe](/docs/self-hosted/twilio-integration#5-vérifier-les-numéros-de-téléphone-des-membres-de-léquipe).

## La page Disponibilité

Ouvrez **Astreinte → Disponibilité**. La carte **Préparation de l'astreinte** liste chaque personne qu'une politique d'astreinte du projet peut joindre, celles qui ont besoin de quelque chose en premier. Toute personne du projet peut l'ouvrir.

Au-dessus de la liste, les tuiles comptent **Intervenants**, **Prêt**, **À configurer** et **Injoignable**. Cliquez sur **Prêt**, **À configurer** ou **Injoignable** pour ne lister que ces intervenants, et cliquez à nouveau pour lister tout le monde.

| Colonne | Ce qu'elle montre |
| --- | --- |
| **Intervenant** | La personne, avec son adresse e-mail. |
| **Statut** | **Prêt**, **Injoignable**, le nombre de lacunes de la personne, ou **Non livré**. |
| **Canaux** | Un segment par canal : plein pour une méthode vérifiée, creux pour une méthode pas encore vérifiée. |
| **Couverture** | Combien de gravités ont une règle, sur chaque onglet, sur le total. |
| **Joint via** | Comment les politiques la joignent : chaque équipe qui l'alerte par une règle d'escalade, par son nom, ou **Direct**, **Planification** ou **Remplacement**. |

**Couverture** sur une ligne montre les méthodes de notification de la personne, pourquoi elle a son statut, et une grille de chaque gravité avec ou sans règle. L'entonnoir filtre la liste par **Intervenant**, **Statut**, **Équipe** ou **Joint via**. La réponse peut dater d'une minute : **Actualiser** la recalcule.

## Rappeler aux gens de terminer leur configuration

Seule la personne elle-même peut ajouter et vérifier ses méthodes de notification et ses règles : la solution est donc de le lui demander.

:::steps
1. Sur la page Disponibilité, cochez les intervenants à qui envoyer un rappel. Un intervenant prêt ne reçoit un rappel que s'il est marqué **Aucun moyen téléphonique** : il n'y a rien d'autre à lui rappeler.
2. Cliquez sur **Envoyer un rappel de configuration**. La confirmation nomme chaque personne à qui un e-mail va être envoyé.
3. Confirmez. Chaque personne reçoit un e-mail qui nomme ce qui manque dans sa propre configuration, avec un lien vers la page qui le corrige.
:::

Un bandeau indique ensuite combien de rappels ont été envoyés, ignorés ou ont échoué, et pourquoi pour chacun de ceux qui n'ont pas été envoyés. Personne ne reçoit plus d'un rappel en 24 heures, et un envoi rappelle au plus 250 personnes. Envoyer des rappels demande **Propriétaire du projet**, **Administrateur du projet** ou **Administrateur des astreintes**, ou **Edit On-Call Policy** dans un rôle personnalisé.

## Appliquer la séquence par défaut

Quand le projet a une séquence par défaut (voir [La séquence par défaut](/docs/notifications/on-call-rules#la-séquence-par-défaut)), vous pouvez la donner aux personnes qui ont déjà leurs propres règles.

:::steps
1. Sur la page Disponibilité, cochez les intervenants.
2. Cliquez sur **Appliquer la séquence par défaut**. La confirmation montre la séquence et nomme toutes les personnes qu'elle change.
3. Confirmez. Les règles de chaque personne pour chaque gravité sont remplacées par la séquence, sur les méthodes qu'elle a vérifiées.
:::

Un moyen qu'une personne n'a pas vérifié est laissé de côté, et elle garde ses propres étapes à sa place ; une personne qui n'a vérifié aucun des moyens de la séquence reste comme avant. Un bandeau indique ensuite, pour chaque personne, ce qui a été appliqué ou pourquoi non, par canal : les numéros et les adresses de personne ne sont affichés. Chaque personne dont les règles ont changé reçoit un e-mail, et chaque changement figure dans le journal d'audit du projet. L'appliquer demande **Propriétaire du projet** ou **Administrateur du projet**, ou **Edit User Notification Rules** dans un rôle personnalisé.

## La disponibilité sur d'autres pages

- Sur la **Vue d'ensemble** d'une politique, **Préparation des intervenants** liste chaque personne que cette politique peut alerter et qui demande une action, et **Revérifier** relit le tout. Votre propre ligne a un bouton vers la page qui corrige le problème ; celle de quelqu'un d'autre ouvre un e-mail à son intention dans votre propre messagerie, avec la solution dedans.
- Sur les **Règles d'escalade** d'une politique, un niveau dont les intervenants ne peuvent pas tous être alertés l'indique sur sa carte. Voir [Le résumé de l'escalade](/docs/on-call/escalation-rules#le-résumé-de-lescalade).
- Sous **Utilisateurs**, ouvrez un membre, puis **Disponibilité** dans la section **Astreinte** : son statut, ses méthodes et sa grille de couverture.
- Pour votre propre configuration, **Paramètres utilisateur → Liste de configuration** vous guide. Voir [La liste de configuration](/docs/notifications/index#la-liste-de-configuration).
- Toute personne dans une politique dont la configuration n'est pas terminée voit **Terminez la configuration de vos notifications** dans la cloche en haut de chaque page, qui ouvre sa liste de configuration.

## L'e-mail hebdomadaire de disponibilité

Une fois par semaine, OneUptime vérifie chaque projet qui a une politique d'astreinte. Quand quelqu'un y est **Injoignable** ou **À configurer**, les Propriétaires du projet reçoivent un e-mail qui liste ces personnes par groupes, celles qui ne peuvent pas du tout être alertées, celles joignables avec des lacunes, et celles joignables mais dont les dernières alertes vers une méthode n'ont pas été livrées, jusqu'à 20 noms chacun, avec un lien vers la page Disponibilité.

Une semaine où tout le monde est prêt n'envoie rien : l'e-mail signifie donc toujours qu'il y a quelque chose à corriger. Quand quelqu'un ne peut pas du tout être alerté, son objet commence par `[Action Required]`.

## Temps d'astreinte de l'utilisateur

**Astreinte → Rapports → Temps d'astreinte de l'utilisateur** montre combien de temps chaque personne a été d'astreinte, sur une période que vous choisissez : **Dernier mois** au départ.

| Colonne | Ce qu'elle montre |
| --- | --- |
| **Utilisateur** | La personne. |
| **Temps pendant lequel l'utilisateur était d'astreinte** | Son temps d'astreinte sur la période, en heures et en minutes. |

Le temps est enregistré à mesure que les personnes prennent et quittent l'astreinte : à partir du moment où un planning qu'une règle alerte leur passe un tour, ou où elles sont ajoutées à une règle directement ou par une équipe, jusqu'à la passation ou jusqu'à leur retrait. Une astreinte assurée par deux politiques à la fois compte une seule fois, et le temps encore en cours compte jusqu'à maintenant.

La **Chronologie des astreintes** et les flux de calendrier montrent les permanences passées selon la rotation telle qu'elle est configurée aujourd'hui. Ce rapport, lui, est écrit au fil de l'eau : utilisez-le pour les revues d'équité et la rémunération des astreintes.

> [!NOTE]
> Sur OneUptime Cloud, le rapport nécessite l'offre **Growth**, et le temps terminé depuis plus de 200 jours est supprimé. Une installation auto-hébergée le conserve en entier.

## Dépannage

:::details Quelqu'un est injoignable, mais a un numéro de téléphone vérifié
Ses méthodes sont peut-être toutes sur des canaux que le projet a désactivés : SMS, appels, WhatsApp et Telegram sont désactivés dans un nouveau projet. Voir [Activer un canal pour votre projet](/docs/notifications/notification-methods#activer-un-canal-pour-votre-projet).

Ou bien les dernières alertes envoyées au numéro n'ont pas été livrées : **Couverture** sur sa ligne l'indique alors, avec le code d'erreur. Le numéro a peut-être changé de titulaire, le téléphone est peut-être éteint, ou la personne a peut-être répondu STOP. Demandez-lui de le vérifier sous **Paramètres utilisateur → Méthodes de notification**, ou d'ajouter une autre méthode. La prochaine alerte livrée à ce numéro le fait de nouveau compter.
:::

:::details Quelqu'un manque dans la liste
La liste ne contient que des personnes qu'une politique d'astreinte peut alerter. Un membre d'équipe qui n'a pas accepté son invitation, quelqu'un dans un planning qu'aucune politique n'alerte et un remplaçant dont le remplacement est terminé n'y figurent pas.
:::

:::details Les propriétaires ne reçoivent jamais l'e-mail hebdomadaire
Il n'est envoyé qu'une semaine où quelqu'un est **Injoignable** ou **À configurer**, et uniquement aux Propriétaires du projet.
:::

## Étapes suivantes

:::cards
- [Comment OneUptime vous joint](/docs/notifications/index): Les méthodes, les règles et le repli derrière chaque statut.
- [Méthodes de notification](/docs/notifications/notification-methods): Ajouter et vérifier les moyens par lesquels OneUptime joint quelqu'un.
- [Comment me joindre](/docs/notifications/on-call-rules): Combler les lacunes, gravité par gravité.
:::
