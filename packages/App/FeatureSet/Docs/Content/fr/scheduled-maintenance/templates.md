# Modèles et événements récurrents

Un modèle de maintenance planifiée enregistre un événement que vous planifiez souvent : son titre et sa description, les moniteurs qu'il met en pause, les pages de statut où il apparaît et qui est prévenu. Utilisez-en un pour remplir le formulaire en un clic, ou rendez-le récurrent pour que OneUptime planifie l'événement à votre place, chaque semaine, chaque mois ou à l'intervalle de votre choix.

:::cards
- [Créer un modèle](#créer-un-modèle): Les étapes du formulaire, avec un nom au début et une planification à la fin.
- [Utiliser un modèle](#utiliser-un-modèle): Remplir un nouvel événement à partir de lui.
- [Événements récurrents](#événements-récurrents): Laisser OneUptime planifier l'événement tout seul.
- [Modifier ou arrêter un modèle](#modifier-ou-arrêter-un-modèle): Le modifier, suspendre sa planification ou le supprimer.
:::

## Comment ça marche

Un modèle est un point de départ. Un événement créé à partir de lui est une copie avec ses propres valeurs : modifier le modèle ensuite ne change que les événements créés après.

```mermaid title="Deux façons dont un modèle devient un événement"
flowchart TB
    template["Un modèle dans<br/>Modèles de maintenance"] --> byhand["Créer à partir d'un modèle<br/>remplit le formulaire"]
    template --> schedule["Récurrent activé<br/>vérifié chaque minute"]
    byhand --> event["Un nouvel événement<br/>dans Planifié"]
    schedule --> event
```

## Avant de commencer

- **Votre forfait.** Sur OneUptime Cloud, les modèles requièrent le forfait **Growth** ou supérieur.
- **Votre rôle.** Créer un modèle requiert **Propriétaire du projet**, **Administrateur du projet**, **Membre du projet**, **Administrateur de la maintenance planifiée** ou **Membre de la maintenance planifiée**, ou un rôle personnalisé autorisé à créer des modèles de maintenance planifiée.

## Créer un modèle

:::steps
### Ouvrir les modèles

Allez dans **Maintenance planifiée → Paramètres → Modèles de maintenance**. **Paramètres** est replié au départ dans le menu latéral : dépliez-le d'abord. Cliquez sur **Créer : Modèle de maintenance planifiée**.

### Nommer le modèle

Dans **Informations du modèle**, donnez-lui un **Nom du modèle** et, si vous le souhaitez, une **Description du modèle**, pour que votre équipe sache quand l'utiliser.

### Décrire l'événement

Dans **Détails de la maintenance**, renseignez le **Titre** et la **Description** avec lesquels démarre chaque événement issu du modèle. **Propriétaires** et **Étiquettes** attendent sous **Plus de champs**.

### Choisir ce qu'il affecte

Dans **Ressources affectées**, choisissez les **Moniteurs**, le **Changer le statut du moniteur en** pour eux, d'éventuelles **Autres ressources affectées**, les pages de statut sous **Afficher l'événement sur ces pages de statut** et les **Notifications aux abonnés**.

### Décider s'il est récurrent

Dans **Récurrent**, laissez **Événement récurrent** désactivé pour un modèle que vous utilisez à la main, ou activez-le, choisissez sa fréquence et son **Fuseau horaire**, et fixez les heures du premier événement dans **Premier événement**. Cliquez sur **Suivant** pour relire la vérification, puis créez le modèle.
:::

Un modèle demande **Changer le statut du moniteur en** même quand il ne nomme aucun moniteur : le statut s'applique aussi aux moniteurs que vous ajoutez quand vous planifiez un événement à partir de lui. Sous **Autres ressources affectées**, un modèle accepte les mêmes ressources qu'un événement de maintenance : hôtes, clusters, bases de données, ressources cloud, sites réseau, services et plus encore.

## Ce qu'un modèle remplit

| Partie de l'événement                             | Créer à partir d'un modèle           | Un événement récurrent          |
| ------------------------------------------------- | ------------------------------------ | ------------------------------- |
| **Titre** et **Description**                      | Remplis, et vous pouvez les modifier | Copiés                          |
| **Moniteurs** et **Changer le statut du moniteur en** | Remplis                          | Copiés                          |
| **Autres ressources affectées**                   | Remplies                             | Copiées                         |
| Les pages de statut et **Notifications aux abonnés** | Remplies                          | Copiées                         |
| **Propriétaires** et **Étiquettes**               | Remplis                              | Copiés                          |
| **Commence le** et **Se termine le**              | La prochaine heure pleine, pour une heure | Calculés à partir de la planification |

## Utiliser un modèle

:::steps
### Choisir le modèle

Dans **Maintenance planifiée → Tous les événements de maintenance**, cliquez sur **Créer à partir d'un modèle**, puis choisissez un modèle sous **Sélectionner le modèle de maintenance planifiée**.

### Vérifier le formulaire

Cliquez sur **Créer à partir d'un modèle**. Le formulaire de création s'ouvre avec les réponses du modèle déjà remplies. Réglez la fenêtre et modifiez ce dont cet événement a besoin.

### Créer l'événement

Parcourez les étapes avec **Suivant**, puis cliquez sur **Créer un événement de maintenance** dans la vérification.
:::

Quand le projet n'a encore aucun modèle, **Créer à partir d'un modèle** le dit et renvoie vers **Modèles de maintenance**.

## Événements récurrents

Un modèle récurrent crée l'événement selon une planification. Vous fixez sa fréquence, le fuseau horaire qu'il garde, et quand le premier événement est créé, quand il commence et quand il se termine ; chaque événement suivant est le premier décalé d'intervalles entiers dans le calendrier de ce fuseau horaire, aux mêmes heures.

| Champ                                    | Ce qu'il signifie                                                                                   |
| ---------------------------------------- | --------------------------------------------------------------------------------------------------- |
| **Événement récurrent**                  | Active la planification.                                                                            |
| **À quelle fréquence souhaitez-vous que cet événement se reproduise ?** | Un nombre et une unité : heures, jours, semaines, mois ou années. |
| **Fuseau horaire**                       | Le fuseau horaire dans lequel les événements gardent leur heure. Un nouveau modèle commence avec le vôtre. |
| **Premier événement planifié à**         | Quand OneUptime crée le premier événement, c'est-à-dire quand ses abonnés apprennent qu'il est planifié. |
| **Le premier événement commence à**      | Quand le premier événement commence.                                                                |
| **Le premier événement se termine à**    | Quand le premier événement se termine.                                                              |

Les trois premiers sont à l'étape **Récurrent**. Les heures du premier événement sont à l'étape **Premier événement**, qui apparaît dès que **Événement récurrent** est activé.

Par exemple, une fenêtre hebdomadaire dont le premier événement est créé un lundi pour le samedi suivant :

| Événement    | Créé               | Commence           | Se termine         |
| ------------ | ------------------ | ------------------ | ------------------ |
| Le premier   | `2030-06-03 09:00` | `2030-06-08 02:00` | `2030-06-08 04:00` |
| Le deuxième  | `2030-06-10 09:00` | `2030-06-15 02:00` | `2030-06-15 04:00` |

Chaque événement garde les heures du premier événement dans le fuseau horaire du modèle, y compris quand on change d'heure pour l'heure d'été : une fenêtre de 02:00 à 04:00 à Berlin y reste de 02:00 à 04:00 en été comme en hiver. Quelques jours se règlent ainsi :

- **Un jour que le mois n'a pas.** Un événement mensuel le 29, le 30 ou le 31 tombe le dernier jour d'un mois plus court, comme le 30 avril ou le 28 février, et revient à son propre jour les mois qui l'ont. Un événement annuel le 29 février tombe le 28 février les autres années.
- **La nuit où l'on avance les horloges.** Une heure qui n'existe pas cette nuit-là, comme 02:30 quand 02:00 saute à 03:00, avance de la durée du saut, à 03:30. Un événement dont le début passe ainsi après sa fin garde la durée du premier événement.
- **La nuit où l'on recule les horloges.** Une heure qui revient deux fois cette nuit-là, comme 01:30 à New York, est la première des deux.
- **Toutes les quelques heures.** Les heures sont comptées à mesure qu'elles passent : un modèle qui se répète toutes les quelques heures se décale donc d'une heure sur l'horloge quand on change d'heure.
- **Un fuseau horaire sans heure d'été.** Un fuseau horaire qui ne change plus d'heure, comme celui de la Colombie-Britannique (America/Vancouver) depuis novembre 2026, garde le même décalage : rien ne bouge.

Un modèle créé avant que les modèles aient un fuseau horaire affiche **UTC**, le fuseau horaire dans lequel ses événements étaient calculés jusque-là. Choisissez le fuseau horaire dans lequel ses heures étaient pensées : à partir de son prochain événement, chaque événement y garde l'heure du premier événement.

Placez **Premier événement planifié à** aussi longtemps avant le début que vous voulez que vos clients soient informés des travaux. Les trois heures doivent être dans le futur quand vous créez le modèle, l'événement doit être créé avant de commencer et de se terminer, et il doit commencer avant de se terminer ; le formulaire indique quelle règle une heure enfreint.

Une tâche vérifie les modèles récurrents chaque minute. Quand arrive la prochaine heure d'un modèle, elle crée l'événement et reporte cette heure au prochain événement de la planification. Si le serveur est resté arrêté un moment, la tâche crée chaque événement manqué qui n'est pas encore terminé. La liste des modèles affiche cette heure dans sa colonne **Événement récurrent**, et **Non** pour un modèle qui ne se répète pas. Un événement créé par la planification est comme les autres : ses règles s'exécutent, ses propriétaires sont ajoutés et ses abonnés apprennent qu'il est planifié.

## Modifier ou arrêter un modèle

Ouvrez un modèle depuis la liste pour voir sa page :

- **Détails du modèle de maintenance planifiée** montre ce avec quoi démarrent les nouveaux événements. Son **Modifier** parcourt **Informations du modèle**, **Détails de la maintenance**, **Pages de statut** et **Récurrent**, puis **Premier événement** pour un modèle qui se répète.
- **Ressources affectées** contient ses **Moniteurs**, leur **Changer le statut du moniteur en** et ses **Autres ressources affectées**, avec son propre **Modifier**.
- **Propriétaires** liste les personnes et équipes à qui appartient chaque événement planifié à partir de lui.

Les modifications s'appliquent aux événements créés après leur enregistrement ; les événements déjà créés gardent leurs propres valeurs. Pour arrêter une planification, désactivez **Événement récurrent** dans **Modifier**, ou supprimez le modèle. Un modèle désactivé garde sa planification : réactivez-le, et il reprend à la prochaine heure de la planification, en sautant les heures où il était désactivé. Supprimer un modèle laisse en place les événements qu'il a créés.

## Dépannage

:::details La création d'un modèle récurrent indique qu'une heure devrait être dans le futur
Les trois premières heures doivent être après l'instant présent quand vous créez le modèle. Avancez-les : la planification se poursuit ensuite à partir du premier événement.
:::

:::details Un modèle récurrent n'a créé aucun événement
Vérifiez que **Événement récurrent** est toujours activé, et regardez l'heure dans la colonne **Événement récurrent** de la liste : l'événement est créé à ce moment-là, pas à son début. La tâche s'exécute chaque minute, laissez donc passer une minute.

Si la liste et la page du modèle disent qu'un événement aurait dû être créé mais ne l'est pas encore, OneUptime n'a pas pu le créer. Il réessaie chaque minute jusqu'à ce que l'événement soit créé ou que son heure de fin soit passée, puis passe au suivant. Sur un OneUptime auto-hébergé, le journal du serveur en donne la raison.
:::

:::details Les événements d'un modèle récurrent ont une heure d'avance ou de retard après le changement d'heure
Ouvrez le modèle et vérifiez son **Fuseau horaire** : ses événements gardent l'heure du premier événement dans ce fuseau horaire. Un modèle créé avant que les modèles aient un fuseau horaire affiche **UTC** : choisissez le fuseau horaire dans lequel ses heures étaient pensées. Les événements déjà créés gardent leurs heures.
:::

:::details Il manque à un événement issu d'un modèle une ressource que j'avais choisie
Sous **Autres ressources affectées**, un modèle accepte les mêmes types de ressources qu'un événement de maintenance. Vous pouvez aussi les ajuster sur l'événement lui-même avec **Modifier** sur sa carte **Ressources affectées**.
:::

## Prochaines étapes

:::cards
- [Créer des événements de maintenance](/docs/scheduled-maintenance/creating-events): Le formulaire qu'un modèle remplit.
- [États de la maintenance](/docs/scheduled-maintenance/states): Comment chaque événement avance une fois créé.
- [Règles et paramètres de la maintenance](/docs/scheduled-maintenance/settings): Ajouter automatiquement propriétaires et étiquettes à chaque nouvel événement.
- [Vue d'ensemble de la maintenance planifiée](/docs/scheduled-maintenance/index): La place des modèles dans le reste de la maintenance.
:::
