# Dossiers de sécurité et playbooks (SOAR)

Événements de sécurité transforme en dossiers ce que trouvent vos règles de détection, votre renseignement sur les menaces et vos produits de sécurité connectés : un dossier pour chaque élément qui mérite d'être examiné, dans lequel sont regroupées toutes les détections qui concernent le même utilisateur, le même hôte ou la même adresse. Les analystes traitent les dossiers dans une file d'attente, et les playbooks y répondent, d'eux-mêmes ou en un clic.

:::cards
- [Origine des dossiers](#origine-des-dossiers): Les règles de détection, le renseignement sur les menaces, les produits connectés, le risque des entités et les personnes.
- [Traiter un dossier](#traiter-un-dossier): L'assigner, enquêter sur ses entités, le fermer avec un verdict.
- [Priorités et statuts des dossiers](#priorités-et-statuts-des-dossiers): Renommez-les, changez leur couleur et leur ordre, et ajoutez les vôtres.
- [Objectifs de réponse](#objectifs-de-réponse): La rapidité avec laquelle un dossier de chaque priorité doit être pris en compte et confiné.
- [Notifications](#notifications): Qui est prévenu d'un nouveau dossier, d'une attribution, d'un objectif de réponse, d'une tâche et d'une étape en attente d'approbation.
- [Playbooks](#playbooks): Des étapes qui s'exécutent sur un dossier, avec une approbation là où elle compte.
- [La vue d'ensemble](#la-vue-densemble): Ce qui demande une intervention maintenant, et la rapidité de traitement des dossiers.
:::

## Fonctionnement

```mermaid title="D'une détection à un dossier fermé"
flowchart TB
    subgraph sources["Détections"]
        direction LR
        rules["Règles de<br/>détection"] ~~~ intel["Renseignement<br/>sur les menaces"] ~~~ products["Produits<br/>connectés"]
    end
    sources --> group{"Un dossier ouvert sur<br/>la même entité ?"}
    group -->|"Oui"| join["La détection<br/>s'y ajoute"]
    group -->|"Non"| open["Un nouveau<br/>dossier s'ouvre"]
    join --> playbooks["Les playbooks<br/>s'exécutent"]
    open --> playbooks
    playbooks --> work["Un analyste<br/>traite le dossier"]
    work --> close["Fermé avec un verdict"]
```

Ouvrez **Produits → Événements de sécurité → Dossiers de sécurité → Dossiers ouverts** pour la file d'attente. **Attribués à moi**, **Non attribué**, **Dossiers fermés** et **Tous les dossiers** sont des pages à part à côté, chacune listant les dossiers que son nom indique.

## Avant de commencer

Les droits sur les dossiers et les playbooks dépendent des trois rôles de sécurité. Propriétaire du projet et Administrateur du projet peuvent tout faire.

| Rôle | Ce qu'il peut faire |
| --- | --- |
| Administrateur de la sécurité | Tout, y compris supprimer des dossiers, retirer des preuves et configurer des playbooks |
| Membre de la sécurité | Ouvrir, assigner, modifier et fermer des dossiers, écrire des notes, traiter des tâches, ajouter des preuves, exécuter des playbooks et approuver ou rejeter leurs étapes |
| Lecteur de la sécurité | Lire les dossiers, les détections, les notes, les tâches, les preuves, les playbooks et leurs exécutions |

Chacune de ces actions peut aussi être accordée isolément, de la création d'un dossier à l'approbation des étapes d'un playbook ; voir [Référence des autorisations](/docs/permissions/reference).

## Origine des dossiers

| Source | Ouvre un dossier quand | Pour la désactiver |
| --- | --- | --- |
| Règles de détection | Une règle correspond | **Ouvrir un dossier en cas de correspondance**, à l'étape **En cas de correspondance** de la règle |
| Renseignement sur les menaces | Un événement nomme un indicateur connu | **Ouvrir un dossier en cas de correspondance**, à l'étape **En cas de correspondance** du flux |
| Produits connectés | Une alerte propre au produit est importée à un niveau égal ou supérieur au seuil de la connexion | **Ouvrir des dossiers à partir de** réglé sur **Jamais**, à l'étape **Interrogation** de la connexion |
| Produits de sécurité dans vos journaux | Une menace qu'un pare-feu, un IDS ou un produit de protection des terminaux écrit dans vos journaux atteint ou dépasse le seuil de Vos journaux | **Ouvrir des dossiers à partir de** réglé sur **Jamais**, sur **Vos journaux** |
| Risque des entités | Le risque d'un utilisateur, d'un hôte ou d'une adresse atteint le seuil du projet | **Dossiers de risque**, dans **Paramètres → Notation du risque** |
| Personnes | Quelqu'un en ouvre un depuis **Dossiers de sécurité**, ou avec **Ouvrir un dossier** dans le panneau d'un événement | Impossible |

Chaque source ouvre des dossiers par défaut, sauf le risque des entités dans les projets créés avant lui : activez-y d'abord **Dossiers de risque** ([Risque des entités](/docs/telemetry/security-entity-risk)). Une connexion ouvre des dossiers pour **Élevé et au-dessus**, sauf si vous choisissez un autre niveau ; les alertes de niveau inférieur sont tout de même importées comme événements. **Vos journaux** fait de même pour les menaces de vos journaux.

Quand plus de menaces arrivent à la fois qu'il ne peut s'ouvrir de dossiers aussitôt, les plus graves ouvrent le leur d'abord et les autres attendent. OneUptime les traite minute après minute, et **Connexions** indique combien attendent encore et depuis quand, sous la **Santé** d'un produit ou sur **Vos journaux**. Au plus 10 000 attendent pour une connexion ou pour **Vos journaux** : au-delà, les moins graves n'ouvrent aucun dossier et sont conservées uniquement comme événements. Parmi les alertes qu'un produit avait déjà quand vous l'avez connecté, seules les 200 plus graves ouvrent des dossiers. Sur une connexion activée, **Importer cette plage de temps** ouvre des dossiers pour les alertes qu'aucune interrogation n'a encore lues ; les plus anciennes sont conservées uniquement comme événements.

### Comment les détections sont regroupées

Une détection porte sur une entité : la valeur selon laquelle sa règle regroupe, comme l'adresse IP d'une règle de force brute, ou l'indicateur que nomme une correspondance de renseignement sur les menaces. Une détection sans entité reste isolée.

- Quand un dossier ouvert porte déjà sur cette entité, la détection s'y ajoute. Les entités et le mappage ATT&CK du dossier s'enrichissent, et sa priorité monte à celle de la détection, sans jamais baisser.
- Quand aucun dossier ouvert ne porte sur elle, un nouveau dossier s'ouvre, nommé d'après la détection, avec la priorité de la détection.
- Une détection qui se déclenche de nouveau incrémente le compteur de sa ligne au lieu d'en ajouter une nouvelle.

La priorité d'un dossier découle de la gravité de la détection, à la priorité prédéfinie du projet pour ce niveau, quel que soit le nom que vous lui avez donné :

| Gravité | Priorité |
| --- | --- |
| Critical ou Fatal | Critical |
| High | High |
| Medium, Unknown ou Other | Medium |
| Low | Low |
| Informational | Informational |

## Traiter un dossier

Les dossiers d'un nouveau projet passent par quatre statuts, que vous pouvez renommer et compléter (voir [Priorités et statuts des dossiers](#priorités-et-statuts-des-dossiers)). Un dossier peut en sauter un, comme un faux positif fermé directement depuis Nouveau, et il peut être rouvert.

| Statut | Signification |
| --- | --- |
| Nouveau | Personne ne l'a encore examiné |
| Investigation en cours | Quelqu'un cherche à comprendre ce qui s'est passé |
| Confiné | La menace ne peut plus nuire ; le nettoyage reste à faire |
| Fermé | Terminé, avec un verdict sur ce que c'était |

Un dossier a son propre menu latéral, comme un incident, et chaque partie du dossier est une page à part :

| Section du menu latéral | Pages |
| --- | --- |
| **Vue d'ensemble** | **Vue d'ensemble**, **Chronologie** |
| **Investigation** | **Déroulé**, **Détections**, **Entités**, **Signaux connectés**, **Preuves**, **Tâches**, **Playbooks** |
| **Notes** | **Notes privées** |
| **Avancé** | **Champs personnalisés**, **Journaux d'audit**, **Supprimer le dossier**, repliés jusqu'à ce que vous cliquiez sur **Avancé** |

Chaque page garde en haut l'en-tête du dossier : son numéro, sa priorité, son statut et son titre, **M'attribuer**, **Exécuter le playbook**, **Déclarer un incident** et **Fermer le dossier**, et, dans le menu ⋯ à côté, **Définir la priorité**, **Attribuer à quelqu'un d'autre**, **Changer le statut**, **Modifier le dossier** et **Supprimer le dossier**. Le dossier se traite ainsi depuis n'importe laquelle de ses pages, et un lien vers le dossier ouvre toujours sa **Vue d'ensemble**. Quand la priorité du dossier a des objectifs de réponse, l'en-tête indique aussi quand le prochain arrive à échéance ([Objectifs de réponse](#objectifs-de-réponse)).

- **Vue d'ensemble** : la description, les libellés et les étapes de statut du dossier, qui l'a en charge et ce qui l'a ouvert, et ses chiffres : combien de détections il compte, depuis combien de temps il est ouvert, et le temps qu'il a fallu pour le prendre en compte et pour le contenir. Sous **Délai de prise en compte** et **Délai de confinement**, elle indique où en est le dossier par rapport à ses objectifs de réponse.
- **Pourquoi ce dossier a été ouvert**, sur la **Vue d'ensemble** : la détection qui a ouvert le dossier et la façon dont sa règle se déclenche (son seuil, le champ selon lequel elle regroupe et la fenêtre dans laquelle elle compte), combien d'événements ont correspondu, d'où ils provenaient et sur quelle période, ce que recherche la règle, et jusqu'où les requêtes sont allées. Sous **Correspondances**, les événements eux-mêmes, les plus anciens en premier : chacun avec ce que recherche la règle mis en évidence, jusqu'où sa requête est allée, la ligne de journal ou le produit dont il provient, et sa **Trace**, ses **Journaux** et son **Exception** à un clic ; la ligne de journal dont il provient s'ouvre dans l'explorateur de journaux sur cette ligne. Cliquez sur un événement pour le voir en entier, avec la ligne de journal dans laquelle il a été lu. **Conserver dans ce dossier**, dans sa ligne ou dans son panneau, conserve l'événement sur la page **Preuves** du dossier, en nommant la détection à laquelle il a correspondu ; un événement que le dossier conserve déjà l'indique, et l'y ouvre. Une détection conserve, quand elle se déclenche, jusqu'à 25 des événements qui lui ont correspondu, et les liste même une fois leur rétention dépassée ; votre rôle voit ceux des sources qu'il peut lire. Une règle qui se déclenche pour de nombreux groupes à la fois, une règle de corrélation aussi, conserve des événements pour chacun d'eux : 1 000 au plus en tout, donc au moins 10 chacun, et jusqu'à 25 quand elle se déclenche à nouveau. Pour une détection antérieure à cette conservation, les correspondances d'une règle sont celles de sa propre condition, pour le groupe de la détection, sur les fenêtres où elle s'est déclenchée ; une correspondance de renseignement sur les menaces liste les événements qui contiennent son indicateur, et l'alerte d'un produit connecté, l'événement sous la forme duquel elle a été envoyée. **Où regarder ensuite** ouvre tout ce qui concerne l'adresse ou l'utilisateur sur lequel porte la détection, les événements et les lignes de journal qui le nomment, les journaux des services dont proviennent ses lignes de journal et les traces de ses requêtes, chacun sur la fenêtre de la détection, ainsi que le **Déroulé** et les **Signaux connectés** du dossier. Les autres détections du dossier sont repliées sous **Autres détections du dossier**.
- **S'agit-il d'une violation de données ?** et **Notifications de violation**, sur la **Vue d'ensemble** d'un dossier portant sur un magasin de données : combien de temps le magasin de données est resté ouvert, qui pouvait le lire, à qui appartenaient les données, les secrets à renouveler et les lois sur les violations de données qui peuvent s'appliquer, avec les notifications que OneUptime AI a rédigées pour qu'une personne les modifie et les copie. Voir [S'agit-il d'une violation de données ?](#sagit-il-dune-violation-de-données).
- **Plan de réponse**, sur la **Vue d'ensemble** : ce qu'il faut faire maintenant pour le dossier, le plus urgent d'abord, sous **Confirmer que la menace est réelle**, **Confiner la menace**, **Corriger ce qui l'a permis** et **Fermer le dossier**. Chaque étape porte sur ce dossier : ses adresses, ses utilisateurs et ses hôtes, jusqu'où ses requêtes sont allées, ce sur quoi sa règle indique qu'elle peut aussi se déclencher, les tactiques et techniques ATT&CK auxquelles se rattachent ses détections, et les playbooks dont dispose le projet. Les étapes propres à une règle de détection, écrites sous **Étapes de réponse** dans son formulaire, viennent en premier dans la partie du plan dont elles relèvent, et les règles de la bibliothèque de règles ont leurs propres étapes. Une étape que OneUptime peut effectuer a son propre bouton : **M'attribuer**, **Ajouter une exception** avec la règle et l'adresse préremplies, **Exécuter le playbook** sur celui qui suspend le compte ou confine l'hôte, ou sur celui que propose OneUptime AI, **Déclarer un incident**, **Marquer comme maîtrisé** et **Fermer le dossier**. L'étape d'une adresse publique la bloque en un clic, **Bloquer 24 heures**, dès qu'une destination applique votre liste de blocage (voir [Bloquer une adresse depuis un dossier](#bloquer-une-adresse-depuis-un-dossier)). Une étape que OneUptime ne peut pas effectuer, comme bloquer un domaine sur votre filtre DNS, indique **Hors de OneUptime**, avec la valeur à un clic du presse-papiers. Là où une connexion bloque sur chaque machine (voir [Liste de blocage](#liste-de-blocage)), bloquer le domaine, le fichier ou le serveur de commande et de contrôle du dossier se fait aussi en un clic : **Bloquer pendant 7 jours**, ou **Bloquer un fichier** pour 30 jours, le met dans la liste de blocage, et l'étape est faite dès que Microsoft Defender ou CrowdStrike Falcon applique le blocage. Cochez une étape quand elle est faite : elle est conservée comme l'une des **Tâches** du dossier, terminée, avec qui l'a faite et quand. Les étapes dont le dossier décide se cochent d'elles-mêmes : il est attribué, un incident a été déclaré, un playbook s'est exécuté, il est confiné ou fermé. Une fois faites toutes les étapes qui confinent la menace, le plan propose **Marquer comme maîtrisé**, qui enregistre le délai de confinement du dossier. Quand OneUptime AI a qualifié le dossier, son évaluation vient en tête du plan, et les étapes qu'il propose sont repliées sous celles du plan. OneUptime vérifie lui-même la plupart des étapes, et indique à côté de chacune ce qu'il a constaté : voir [Comment OneUptime vérifie une étape](#comment-oneuptime-vérifie-une-étape).
- **OneUptime AI**, sur la **Vue d'ensemble** : ce que OneUptime AI a tiré du dossier, la priorité et le playbook qu'il propose, et les preuves derrière. Voir [OneUptime AI dans la sécurité](/docs/telemetry/security-ai).
- **Impact**, sur la **Vue d'ensemble** : ce que le dossier met en danger : si OneUptime a vu ses ressources atteintes depuis Internet, à qui elles appartiennent, ce qui a changé en dernier sur elles, et les données à risque - les magasins de données contenant des données sensibles que nomme le dossier ou que ses utilisateurs et rôles peuvent atteindre (voir [Intégrations de Sécurité des données](/docs/data-security/integrations#opérations-de-sécurité)). Dépliez-le pour voir ce que chaque ressource appelle et ce qui l'appelle, les moniteurs et pages de statut qui la surveillent, et les machines avec lesquelles les adresses du dossier ont communiqué.
- **MITRE ATT&CK**, sur la **Vue d'ensemble** : les tactiques et techniques auxquelles se rattachent ses détections, chacune liée à sa page sur attack.mitre.org.
- **Chronologie** : tout ce qui est arrivé au dossier, avec son auteur.
- **Déroulé** : ce qui s'est passé, dans l'ordre, dans tout OneUptime : chaque détection et les événements de sécurité qui la sous-tendent, jusqu'où leurs requêtes sont allées, les exceptions qu'elles ont levées, les changements sur les ressources que le dossier nomme, les incidents et alertes déclenchés sur elles, et ce que l'équipe a fait. Les nombreuses sondes d'un scanner tiennent sur une ligne, et chaque ligne ouvre ce qu'elle nomme, comme la trace de la requête ou l'exception.
- **Détections** : ce qui s'est déclenché pour ouvrir le dossier ou s'y ajouter, combien de fois, et le dernier événement correspondant.
- **Entités** : les utilisateurs, hôtes et adresses sur lesquels porte le dossier, avec leur activité dans l'ensemble de vos événements de sécurité des 7 derniers jours. Chacun s'ouvre dans **Corréler**.
- **Signaux connectés** : les hôtes, clusters, services et membres que le dossier nomme, tels que OneUptime les connaît, et ce qui se passait sur chacun autour de ses détections : leurs journaux, traces et métriques, ce qui est ouvert sur eux et ce qui a changé. Voir [Signaux connectés](/docs/telemetry/security-connected-signals).
- **Preuves** : les fichiers, les liens et les événements de sécurité conservés sur le dossier, chacun avec qui l'a ajouté et quand. Le bouton **Ajouter un fichier** téléverse un fichier de 10 Mo au plus et enregistre le SHA-256 de ce qui a été téléversé, pour que quiconque le télécharge plus tard puisse vérifier que c'est bien ce qui a été conservé ; le bouton **Ajouter un lien** renvoie vers des preuves conservées ailleurs. Seul un Administrateur de la sécurité peut retirer une preuve, et la **Chronologie** du dossier indique ce qui a été ajouté et retiré. Un événement de sécurité y est conservé tel qu'il était, avec **Ajouter au dossier** sur **Événements** ou sur la page d'une [chasse](/docs/telemetry/security-events#chasses), ou avec **Conserver dans ce dossier** sur un événement qui a correspondu à une détection, et **Voir l'événement** l'ouvre. L'étape **Preserve the evidence** d'un playbook y conserve aussi les événements derrière les détections du dossier.
- **Tâches** : ce qu'il faut faire sur le dossier, qui s'en charge et si c'est fait. Ajoutez une tâche en une ligne, confiez-la à quelqu'un et cochez-la quand elle est faite. La personne à qui elle est confiée est prévenue, sauf si elle l'a prise elle-même, et le menu indique combien de tâches sont ouvertes à côté de **Tâches**. L'étape **Ajouter des tâches** d'un playbook ajoute aussi des tâches, en laissant de côté celles que le dossier a déjà.
- **Playbooks** : ce que chaque playbook a fait sur le dossier, étape par étape, et les étapes en attente d'approbation. Tant que des exécutions attendent, le menu indique combien à côté de **Playbooks**.
- **Notes privées** : ce que l'équipe a écrit sur le dossier. Le menu **Modèles** de l'éditeur insère l'un des modèles de notes du projet dans une note.
- **Champs personnalisés** : les champs propres au projet, remplis pour ce dossier, et **Modifier les champs** pour les modifier. Dès que le projet a un champ, la **Vue d'ensemble** les affiche aussi, dans sa dernière carte. Voir [Champs personnalisés, modèles de notes et numérotation](#champs-personnalisés-modèles-de-notes-et-numérotation).
- **Journaux d'audit** : chaque modification apportée au dossier, et qui l'a faite. Voir [Journaux d'audit](/docs/configuration/audit-logs).
- **Supprimer le dossier** : supprime définitivement le dossier, avec ses détections, ses notes, sa chronologie et ses exécutions de playbooks. Pour en garder la trace, clôturez-le plutôt avec un verdict.

### Comment OneUptime vérifie une étape

Une coche dit que quelqu'un a fait une étape. OneUptime vérifie aussi lui-même les étapes du **Plan de réponse** d'un dossier, d'après ce qui s'est réellement passé : chaque minute tant que le dossier est ouvert, et aussitôt qu'une étape est cochée, qu'une tâche change ou qu'un playbook confine quelque chose. À côté de chaque étape qu'il a vérifiée, le plan indique ce qu'il a constaté :

| À côté de l'étape | Signifie |
| --- | --- |
| **Vérifié par OneUptime** | OneUptime a vu l'étape faite, et elle tient. Personne n'a besoin de la cocher |
| **Semble faite** | Ce que voit OneUptime correspond à une étape faite, sans le prouver. **Confirmer** la coche à votre nom |
| **Pas encore faite** | OneUptime voit que l'étape reste à faire |
| **OneUptime ne peut pas le dire** | OneUptime n'a rien pour vérifier l'étape, et dit pourquoi, avec **Comment permettre à OneUptime de vérifier ceci** |
| **Ne tient plus** | L'étape était faite, et ne fonctionne plus, comme une adresse bloquée qui passe de nouveau |
| **Pas nécessaire pour l'instant** | Rien ne s'est produit qui demande l'étape |

**Comment nous le savons**, à côté de ce que OneUptime a constaté, affiche le reste : ce qu'il a vu d'autre, un lien vers les traces ou le produit qu'il a lu, et quand il a vérifié. La progression du plan compte les étapes que OneUptime a vérifiées lui-même, comme dans « 4 sur 9 faites, 3 vérifiées par OneUptime ».

| Étape | Ce que lit OneUptime |
| --- | --- |
| Bloquer l'adresse | Si une destination détient un blocage de l'adresse inscrit sur votre [liste de blocage](#liste-de-blocage) et l'a relu, et si des requêtes de l'adresse atteignent encore votre application, dans ses traces et ses journaux d'accès. Un blocage qu'une destination détient est vérifié ; un blocage que rien n'applique ne l'est pas. Une adresse qui se tait sans blocage semble faite : elle a peut-être été bloquée, ou s'est peut-être simplement arrêtée |
| Vérifier que rien d'autre n'est passé | Comment s'est terminée chaque requête de l'adresse depuis la première détection du dossier. Quand votre application les a toutes refusées, l'étape est vérifiée |
| Suspendre le compte | Le compte dans Okta, Microsoft Entra ID ou Google Workspace : suspendu, ou désactivé avec ses sessions fermées après l'ouverture du dossier |
| Couper l'hôte du réseau | L'hôte dans CrowdStrike Falcon ou Microsoft Defender for Endpoint : confiné, ou isolé |
| Bloquer le domaine, le fichier ou le serveur sur chaque machine | Son blocage dans la liste de blocage : fait tant que Microsoft Defender ou CrowdStrike Falcon l'applique, pas fait tant qu'il est en cours ou refusé, ce que l'étape indique |
| Déclarer un incident | Si une requête a franchi les contrôles de votre application, ou si un moniteur des services qu'elle a atteints est tombé en panne, pendant que le dossier était ouvert. Tant que ce n'est pas le cas, l'étape n'est pas nécessaire pour l'instant |
| Écarter un faux positif | Rien : vous seul pouvez l'écarter. L'étape liste ce que OneUptime sait de l'adresse : si l'un de vos enregistrements la possède, les flux de renseignements sur les menaces qui la répertorient, et les utilisateurs connectés qui l'ont utilisée au cours des 30 derniers jours |
| Corriger la route visée par l'attaque | Les requêtes d'attaque vers la route, dans les traces et les journaux de votre application, avant et après la mise en production d'un changement sur le service qui la sert : une pull request qu'a ouverte l'étape **Fix the code with AI** d'un playbook ou que vous avez liée avec **Lier une pull request**, ou tout déploiement ou toute nouvelle version du service. Dès qu'assez de requêtes de la même attaque ont été refusées depuis, ou tenues à l'écart de la base de données qu'elles atteignaient auparavant, l'étape est vérifiée. Sans attaque depuis, elle indique qu'il n'y a eu aucune tentative depuis le correctif, et semble faite |
| Réinitialiser le mot de passe | Le compte dans Okta ou Microsoft Entra ID : son mot de passe modifié, et ses sessions fermées, après l'ouverture du dossier. Google Workspace n'indique pas quand un mot de passe a changé : OneUptime ne peut donc pas le dire |
| S'assurer que les comptes utilisent la MFA | Chaque compte visé par l'attaque, dans Okta, Microsoft Entra ID ou Google Workspace : un facteur actif, une méthode MFA ou la validation en 2 étapes. Avec la MFA sur chacun d'eux, l'étape semble faite : aucun produit n'indique si les échecs de connexion entraînent un verrouillage, c'est donc à vous de le confirmer |
| Annuler ce qui a changé sur le compte | Ce que, d'après les événements du dossier, l'attaque a donné aux comptes - un rôle d'administrateur, une stratégie, un groupe, une application, un appareil MFA, une clé ou un mot de passe, un compte qu'elle a créé - et, dans AWS, les rôles qu'elle a créés, dotés d'une stratégie ou amenés à approuver quelqu'un d'autre, chacun relu dans Okta, Microsoft Entra ID, Google Workspace ou AWS IAM. Quand tout ce que OneUptime a pu relire est annulé, l'étape semble faite, jamais vérifiée : une modification faite autrement peut ne pas figurer dans les événements du dossier. Ce que OneUptime ne peut pas relire, comme une modification dans un produit auquel il n'a aucune connexion, l'étape le nomme point par point pour que vous le confirmiez, avec ce qu'il faut accorder pour qu'il puisse le relire |

- Une étape faite en dehors de OneUptime compte aussi. Bloquez l'adresse sur votre propre pare-feu, et OneUptime voit ses requêtes s'arrêter ; suspendez le compte dans Okta, et OneUptime le relit.
- Vous pouvez toujours cocher une étape vous-même, même une étape que OneUptime ne voit pas faite. Une étape que OneUptime a vérifiée n'a pas besoin de coche.
- Quand une étape faite ne tient plus, le plan le dit tout en haut, la **Chronologie** du dossier dit ce que OneUptime a vu, et les personnes qui s'occupent du dossier sont prévenues : voir [Notifications](#notifications).
- OneUptime ne peut pas voir les requêtes d'une adresse quand votre application ne lui envoie ni traces ni journaux, quand ses traces n'indiquent pas de quelle adresse vient chaque requête, ou quand elles portent les adresses de Cloudflare ou d'un équilibreur de charge placé devant votre application au lieu de celles de vos visiteurs. Enregistrez l'adresse propre de la connexion et l'en-tête `X-Forwarded-For` sur les spans serveur de votre application, et assurez-vous que le proxy placé devant est un proxy auquel les Événements de sécurité font confiance : voir [Quelle adresse un événement désigne](/docs/telemetry/security-events#quelle-adresse-un-événement-désigne).
- OneUptime lit les comptes et les hôtes au moyen des connexions du projet aux produits qui les détiennent, celles qu'utilise [Répondre avec OneUptime](#répondre-avec-oneuptime). Sans connexion, il ne peut pas le dire.
- Un produit qui ne répond pas, ou une lecture qui échoue, ne compte jamais comme une étape non faite : l'étape dit que OneUptime n'a pas pu la vérifier pour le moment, et OneUptime réessaie dans quelques minutes, puis après une attente deux fois plus longue chaque fois qu'il n'y parvient toujours pas, et au moins une fois par heure. Les requêtes d'une adresse vers votre application ne sont comptées qu'une fois, un quart d'heure à la fois, quand ce quart d'heure date d'une heure. Chaque vérification ne lit donc qu'environ la dernière heure de vos traces et journaux, quelle que soit la quantité que votre application envoie : une trace ou une ligne de journal qui arrive à OneUptime plus d'une heure après sa requête n'est pas comptée. Un dossier dont les requêtes ne sont pas encore comptées, par exemple s'il était ouvert avant votre mise à niveau, est compté une heure de requêtes à la fois, avec une nouvelle vérification chaque minute. D'ici là, ses étapes disent que OneUptime n'a pas pu lire les requêtes de votre application pour le moment.
- Le correctif d'une route n'est vérifié qu'une fois l'attaque elle-même refusée : un déploiement seul n'est pas un correctif. OneUptime attend qu'assez d'attaques aient été refusées depuis la mise en production du correctif, et jamais moins de 3 : au rythme où elles passaient auparavant, au moins l'une d'elles serait presque sûrement (95 %) passée si rien n'avait changé. L'étape indique combien elle en attend, et surveille la route pendant 7 jours après la mise en production du correctif, comme dans « Surveillance de /api/search jusqu'au 27 nov. ». Quand presque aucune ne passait auparavant, les attaques ne peuvent pas montrer qu'un correctif a fonctionné, et l'étape reste **Semble faite** pour que vous la confirmiez.
- OneUptime voit qu'un correctif est mis en production quand il voit les déploiements du service : envoyez-les à OneUptime, ou indiquez `service.version` dans la télémétrie de votre application (voir [Déploiements et changements](/docs/telemetry/change-events)). Une pull request ouverte par **Fix the code with AI** est conservée dans le dossier, et son déploiement est rattaché à son commit. Les requêtes arrêtées en périphérie de votre réseau, par Cloudflare par exemple, n'ont jamais atteint votre application : elles ne disent donc rien du correctif.
- Vous avez corrigé la route dans votre propre pull request ? **Lier une pull request**, sur l'étape de correction de la route, prend son adresse. OneUptime la suit comme il suit les siennes : il lit le moment où elle est fusionnée, rattache son commit de fusion au déploiement qui l'a mise en production, et l'étape indique alors « Depuis la mise en production de v2.4.1… », avec la pull request à un clic. Son dépôt doit être connecté dans Code (GitHub, GitLab, Forgejo ou Gitea), pour que OneUptime puisse la lire ; une pull request hébergée ailleurs est refusée, en indiquant pourquoi, et le correctif compte quand même dès qu'un déploiement du service est enregistré. Lier une pull request demande un rôle qui peut traiter les tâches du dossier ; toute personne qui peut voir le dossier voit les liens et, au moment où ils se produisent, sans recharger, un lien ajouté ou retiré, sa fusion et le déploiement qui l'a mis en production. La **Chronologie** du dossier dit qui en a lié une, quand elle a été mise en production, et qui en a retiré une.
- Les modifications qu'une attaque a apportées aux comptes sont lues dans les événements du dossier : le System Log d'Okta, le journal d'audit de Microsoft Entra ID, le journal d'audit de Google Workspace et AWS CloudTrail. Avec une modification toujours en place, l'étape est **Pas encore faite** et la nomme ; avec une modification annulée puis revenue, elle passe à **Ne tient plus**. OneUptime n'annule jamais une modification lui-même : elle peut venir du propriétaire du compte. Pour les relire, il faut, dans Okta, un jeton d'API d'un administrateur qui gère les utilisateurs et les applications ; dans Microsoft Entra ID, les autorisations d'application Directory.Read.All et UserAuthenticationMethod.Read.All ; dans Google Workspace, les champs d'application que liste [Confinement](#confinement), et `https://www.googleapis.com/auth/admin.directory.group.member.readonly` pour un groupe ; dans AWS, la [connexion cloud](/docs/telemetry/cloud-accounts#vérifications-des-dossiers-de-sécurité) du compte, avec **Vérifications des dossiers de sécurité** activé.
- Chaque modification dans AWS n'est relue que par une connexion cloud qui atteint le compte où elle a été faite : celle dont les **Journaux d'audit cloud** ont lu son événement CloudTrail, un rôle dans ce compte, celui de votre organisation, ou une clé d'accès de ce compte. Une connexion dont **Vérifications des dossiers de sécurité** est désactivé n'est jamais interrogée, si bien qu'aucun appel refusé n'apparaît dans votre CloudTrail : l'étape nomme la modification pour que vous la confirmiez, et indique d'activer le paramètre. Sous l'étape, chaque modification est marquée comme annulée, toujours en place ou à confirmer par vous, à côté de la façon de permettre à OneUptime de relire le reste, qui renvoie à la connexion dans Cloud → Connecter, ou à Cloud → Connecter pour connecter le compte, si vous pouvez le voir : au formulaire de la connexion si vous pouvez la modifier, et sinon à la liste des connexions ouverte sur cette seule connexion, avec son nom, jusqu'à ce que vous choisissiez **Afficher toutes les connexions**. La ligne qui indique quel champ d'application manque à une connexion Google Workspace renvoie de la même façon à cette connexion dans Événements de sécurité → Connexions.
- Les modifications d'un rôle sont relues de la même façon. Un rôle créé par l'attaque est là jusqu'à ce qu'il soit supprimé, et une stratégie qu'elle a donnée à un rôle jusqu'à ce qu'elle soit retirée. Une lecture ne peut pas annuler une politique d'approbation : la politique d'approbation actuelle du rôle est donc comparée à celles que l'attaque a définies, annulée dès que le rôle ne laisse plus entrer aucun des comptes extérieurs ni aucun des fournisseurs d'identité qu'elles laissaient entrer, toujours en place tant qu'elle est la dernière que l'attaque a définie, et à confirmer par vous sinon. OneUptime ne supprime ni ne modifie jamais un rôle.
- Sous un rôle, l'étape nomme ceux qu'il laisse entrer : les comptes extérieurs qu'approuve sa politique d'approbation, et chaque fournisseur d'identité qu'il laisse entrer, tel que le fournisseur OIDC de GitHub Actions, Google, Amazon Cognito ou un fournisseur SAML, avec la revendication à laquelle ses conditions soumettent le jeton, comme dans « Les jetons de token.actions.githubusercontent.com peuvent endosser le rôle Deploy lorsque leur revendication sub correspond à repo:octo-org/app:* ». Un accès ouvert à n'importe qui est signalé : une politique d'approbation qui approuve tous les comptes AWS, une qui laisse entrer GitHub Actions ou un autre fournisseur que toutes les organisations partagent sans limiter la revendication qui distingue les organisations (`sub` pour GitHub Actions, `aud` pour Amazon Cognito et Google), même avec un caractère générique à la place de l'organisation, et une qui laisse entrer un fournisseur qui vous est propre sans limiter `sub` ni `aud`.
- Une stratégie en ligne que l'attaque a écrite sur un utilisateur ou un rôle est relue d'après son document, car en écrire une remplace le document d'une stratégie de ce nom : toujours en place tant que son document est celui que l'attaque a écrit, et annulée dès que la stratégie est supprimée ou que son document est un autre, comme l'ancien remis en place. OneUptime conserve les 1 000 premiers caractères de chaque valeur d'un événement CloudTrail, si bien qu'il relit en entier un document plus long, ou une politique d'approbation plus longue, dans l'historique des événements CloudTrail du compte, qui conserve 90 jours d'événements. Vous la confirmez quand OneUptime ne peut pas trancher : AWS a refusé de lire le document, l'historique des événements n'a plus celui de l'attaque, ou la stratégie est revenue à un document que les événements du dossier montrent écrit plus tôt, qui peut être l'ancien ou le premier de l'attaque.
- Lire la MFA d'un compte dans Microsoft Entra ID nécessite l'autorisation d'application UserAuthenticationMethod.Read.All, en plus de celles que liste [Confinement](#confinement).

**Marquer les dossiers comme maîtrisés une fois vérifiés**, sous **Produits → Événements de sécurité → Paramètres → Statuts des dossiers**, fait passer un dossier à Maîtrisé dès que chaque étape qui le confine est **Vérifié par OneUptime** ou **Pas nécessaire pour l'instant**. Son délai de confinement est enregistré, et la **Chronologie** du dossier dit que OneUptime a vérifié chaque étape qui confine la menace. Une étape qui semble seulement faite, ou une coche, ne fait jamais avancer un dossier à elle seule. Le paramètre est activé dans chaque projet, et un Propriétaire du projet ou un Administrateur du projet peut le désactiver : un dossier reste alors où il est jusqu'à ce que quelqu'un le marque comme Maîtrisé.

Toute personne qui peut voir un dossier voit ce que OneUptime a constaté. Personne ne le modifie : une personne qui n'est pas d'accord coche l'étape elle-même, ce qui demande un rôle qui peut traiter les tâches du dossier.

### Bloquer une adresse depuis un dossier

Une adresse publique sur laquelle porte le dossier a sa propre étape dans le **Plan de réponse**. Tant qu'une destination applique votre liste de blocage, comme Cloudflare, [AWS WAF](/docs/telemetry/cloud-aws-waf-blocklist) ou un pare-feu qui lit une liste, l'étape la nomme, comme dans « Bloquer 35.205.11.131 sur Cloudflare. » **Bloquer 24 heures** y bloque l'adresse, et le menu à côté propose **Défi à la place**, **Bloquer 7 jours** et **Bloquer jusqu'à sa levée**, que seul un Administrateur de la sécurité, un Administrateur du projet ou un Propriétaire du projet peut choisir. Les personnes réussissent un défi ; les scripts et les clients API, non. Sur la page **Entités** du dossier, **Bloquer…** sur une adresse fait de même, et demande pour combien de temps.

- Un blocage passe par le moteur de playbooks, comme le blocage d'un playbook : il est conservé sur la page **Playbooks** du dossier, dans sa **Chronologie** et dans le journal d'audit. Il attend l'approbation d'une autre personne, sauf si vous êtes Administrateur de la sécurité, Administrateur du projet ou Propriétaire du projet.
- Il est refusé, avec la raison, pour une adresse que les requêtes du dossier n'ont fait que revendiquer, pour l'une de vos propres adresses ou une adresse protégée, et pour une adresse qu'un blocage couvre déjà.
- Une adresse passée par un proxy privé que vous n'avez pas listé peut avoir été écrite par le client : l'étape indique par quel proxy elle est passée, pourquoi OneUptime ne fait pas confiance à ce proxy, et comment le lister sous **Proxys de confiance**, avant que vous ne la bloquiez. Rien ne bloque automatiquement une telle adresse (voir [Les proxys qui travaillent au niveau TCP](/docs/telemetry/security-events#les-proxys-qui-travaillent-au-niveau-tcp)).
- Dès qu'une destination détient le blocage, l'étape est faite et indique où, depuis quand, par qui et jusqu'à quand, avec **Lever**. Tant qu'aucune destination ne le détient, l'étape le dit et n'est pas faite.
- Tant que rien n'applique votre liste de blocage, l'étape indique comment connecter Cloudflare, AWS WAF ou un pare-feu, et **Comment la bloquer** montre l'adresse dans le tableau de bord Cloudflare, l'AWS CLI, nginx et nftables.
- Fermer un dossier comme **Faux positif** ou **Positif bénin** propose de lever les blocages qu'il a faits, cochés, en nommant chacun.
- Une adresse bloquée dans les 30 jours avant l'ouverture du dossier l'indique, par exemple "Déjà bloquée deux fois, la dernière fois le 12 nov. (dossier CASE-812).", et son bouton propose l'échelon suivant de l'échelle que gravit la [réponse automatique](/docs/telemetry/security-automatic-response) : 1 heure, puis 24 heures, puis 7 jours, jamais moins de 24 heures ici. Quand le dernier blocage visait l'adresse au sein d'un réseau plus large, la ligne nomme ce réseau, par exemple "Déjà soumise une fois à un défi au sein du réseau AS14061, le 12 nov. (dossier CASE-812)." : un réseau soumis à un défi par son ASN sur [Campagnes](/docs/telemetry/security-events#campaigns) compte pour une adresse dont les événements Cloudflare nomment cet ASN.
- Quand d'autres adresses ont envoyé les mêmes requêtes avec les mêmes outils au cours des 7 derniers jours, l'étape dit combien, et **Bloquer toute la campagne** les bloque avec l'adresse du dossier en un seul blocage qui attend une seule approbation, en listant chaque adresse. Chaque adresse que vous gardez est cochée ; l'une des vôtres ou une adresse protégée, une adresse déjà bloquée et une adresse qu'un utilisateur connecté a utilisée au cours des 30 derniers jours sont exclues, avec la raison.

### Traiter les dossiers depuis la file d'attente

Inutile d'ouvrir un dossier pour le traiter. Dans les listes de la file d'attente, le menu ⋯ de la ligne d'un dossier propose **M'attribuer**, **Attribuer à quelqu'un d'autre**, **Changer le statut** et **Changer la priorité**. Pour traiter plusieurs dossiers à la fois, sélectionnez-les et utilisez les mêmes actions sous **Actions groupées** : elles indiquent quels dossiers ont été modifiés, lesquels sont restés tels quels, et pourquoi.

- Pour confier un dossier à quelqu'un d'autre, utilisez **Attribuer à quelqu'un d'autre** et choisissez une personne, ou une équipe. Le dossier d'une équipe attend sous **Non attribué** jusqu'à ce que quelqu'un de l'équipe le prenne en charge.
- Un statut qui ferme un dossier demande un verdict et une note de clôture, comme **Fermer le dossier**.
- Un dossier fermé n'est attribué à personne. Pour le traiter à nouveau, rouvrez-le avec **Changer le statut**.

### Fermer un dossier

**Fermer le dossier** demande un verdict et une note de clôture facultative :

| Verdict | Signification |
| --- | --- |
| Vrai positif | Une activité malveillante ou non autorisée a bien eu lieu |
| Positif bénin | L'activité était réelle mais attendue, comme un test d'intrusion ou une tâche d'administration |
| Faux positif | La détection était erronée : la règle ou les données ont mal interprété une activité normale |
| Indéterminé | Les informations ne suffisaient pas pour trancher |

Les verdicts sont comptabilisés sur la vue d'ensemble. Une règle dont les dossiers se ferment sans cesse en faux positif est une règle à ajuster.

Tant que des tâches du dossier sont encore ouvertes, la fenêtre **Fermer le dossier** indique combien.

Un dossier ouvert à partir d'alertes Google SecOps les ferme aussi dans Google SecOps, avec le verdict et la note de clôture, quand sa connexion a **Fermer les alertes quand leur dossier est fermé** activé : voir [Google SecOps](/docs/integrations/google-secops#fermer-les-alertes-quand-leur-dossier-est-fermé).

### Déclarer un incident

**Déclarer un incident** ouvre un incident OneUptime pour le dossier, avec la gravité de votre choix, et les relie dans les deux sens : la description de l'incident nomme le dossier, et l'en-tête du dossier renvoie vers l'incident. L'astreinte, les pages de statut et le post-mortem prennent ensuite le relais. Il faut un rôle qui puisse à la fois traiter des dossiers et créer des incidents.

### S'agit-il d'une violation de données ?

Un dossier portant sur un magasin de données répond, sur sa **Vue d'ensemble**, à la question que pose chaque exposition. Sécurité des données évalue d'elle-même une exposition Critique d'un magasin de données contenant des données de niveau Restreint ou Confidentiel, dès qu'elle ouvre le dossier ; tout autre dossier portant sur un magasin de données attend **Évaluer cette exposition**, qui demande quel magasin évaluer quand le dossier en concerne plusieurs (voir [S'agit-il d'une violation de données ?](/docs/data-security/integrations#sagit-il-dune-violation-de-données) pour la manière dont elle est établie). **S'agit-il d'une violation de données ?** indique d'abord qu'il ne s'agit pas d'un conseil juridique et que rien n'est envoyé depuis cette carte, puis :

- la loi sur les violations de données à respecter en premier : ce qu'elle exige et de qui, son délai dans les unités propres à la loi - heures, jours calendaires, jours ouvrés -, sa date d'échéance et le temps qu'il reste, compté à partir de la découverte de l'exposition par Sécurité des données. Une notification que la loi exige immédiatement passe avant toutes les autres. Tant que personne ne sait où vivent les personnes concernées par les données, la carte pose d'abord cette question à la place ;
- si les lectures ont été journalisées, sous la forme « Les lectures n'ont pas été journalisées. Considérez les données comme lues. » lorsqu'elles ne l'ont pas été, et combien de comptes extérieurs à votre entreprise pouvaient lire le magasin de données . Si le magasin de données est un bucket S3 qui journalise ses accès, **Lire les journaux d'accès** compte les lectures venues de l'extérieur de vos comptes pendant qu'il était ouvert, et nomme les comptes extérieurs à une personne autorisée à voir qui peut y accéder;
- combien de temps le magasin de données est resté ouvert, à qui appartenaient les données et les secrets à renouveler, sous **Durée d'ouverture**, **À qui sont les données** et **Secrets à renouveler** ;
- sous **Lois sur les violations de données**, chaque loi du tableau qui peut s'appliquer, puis celles qui le peuvent si certaines des personnes concernées vivent ailleurs, et le reste replié jusqu'à ce que vous l'affichiez. **Afficher les détails** indique qui est informé, ce qu'une personne vérifie avant que la loi s'applique, ou pourquoi elle ne s'applique pas, et renvoie au texte même de la loi avec le jour où il a été vérifié. Ce que le tableau ne couvre pas suit, en termes simples . Tant que personne n'a indiqué dans quels États vivent les personnes concernées, les lois des États américains sont regroupées, les notifications de chaque État sous son nom;
- sous **Où vivent les personnes concernées**, les pays que montrent les données et les lieux qu'indique une personne, que les lois suivent dès lors . Les régions sont des pastilles, et les États américains une liste où chercher, y compris le district de Columbia, Porto Rico, Guam et les îles Vierges des États-Unis ;
- sous **Propriétaire des données**, l'interrupteur **Nous détenons ces données pour une autre organisation**. Activé, il ajoute les notifications que la loi demande à un prestataire ou à un fournisseur de services d'envoyer au propriétaire des données, et la carte indique qui l'a activé ou désactivé. Tant que personne ne l'a indiqué, ce que le tableau ne couvre pas précise que ces notifications attendent la réponse ;
- sous **Liste de contrôle du dossier**, chaque tâche qu'ajoute le playbook **Fermer une exposition de données**, à laquelle l'évaluation répond, avec **Ouvrir les tâches**. Dans les **Tâches** du dossier, chacune de ces tâches affiche la même réponse sous son titre, avec un lien vers **S'agit-il d'une violation de données ?**.

**Notifications de violation**, en dessous, contient le compte rendu de OneUptime AI : **Ce que cela signifie**, puis la **Notification à l'autorité**, la **Communication aux personnes concernées** et le **Résumé interne**, chacun replié jusqu'à ce que vous l'ouvriez, avec **Copier** à côté et une ligne indiquant qu'il s'agit d'un brouillon, pas d'un conseil juridique. Là où quelqu'un a dit que votre organisation détient les données pour une autre, la **Notification au propriétaire des données** vient en premier parmi les notifications : ce que chaque loi qui peut s'appliquer vous demande de dire au propriétaire des données, dans son délai, comme la notification d'un État américain au propriétaire, celle d'un partenaire commercial à son entité couverte selon HIPAA dans les 60 jours, qui nomme chaque personne autant qu'il le peut, et celle d'un sous-traitant à son responsable du traitement selon le RGPD ou le UK GDPR sans retard injustifié, avec ce que l'article 33(3) demande au responsable du traitement de notifier. Tant que les données appartiennent à votre propre organisation, cette partie n'existe pas, et un brouillon conservé d'une réponse précédente attend qu'on le dise de nouveau. **Rédiger avec OneUptime AI** rédige chaque partie que personne n'a modifiée ; **Modifier** fait d'une partie la vôtre, qui n'est plus jamais rédigée. Un brouillon écrit avant que les faits changent l'indique. **Exporter en PDF** et **Exporter en Markdown** téléchargent les notifications en un seul document - l'évaluation, chaque loi avec sa source et chaque partie telle qu'enregistrée en dernier - toujours à l'état de brouillon, qui commence par indiquer qu'il ne s'agit pas d'un conseil juridique et que rien n'a été envoyé.

Les cartes sont affichées pour les lecteurs du dossier qui peuvent aussi lire le magasin de données et ses détections. Évaluer, rédiger, modifier et indiquer où vivent les personnes concernées et à qui appartiennent les données nécessitent aussi l'autorisation de modifier le dossier.

## Priorités et statuts des dossiers

Chaque projet a ses propres priorités et statuts de dossier, sous **Produits → Événements de sécurité → Paramètres → Priorités des dossiers** et **Statuts des dossiers**. Renommez-les, changez leur couleur, faites-les glisser dans un autre ordre et ajoutez les vôtres, comme un statut « Triage » ou une priorité « Urgence » au-dessus de **Critique**. Un nouveau nom s'affiche partout à la fois : dans la file, sur les pages des dossiers et la vue d'ensemble, dans les notifications, dans Slack, Microsoft Teams, Mattermost et Matrix, et dans les messages des playbooks.

Certains sont prédéfinis, car OneUptime lit ce qu'ils signifient. On peut les renommer et changer leur couleur, mais pas les supprimer ni les archiver, et ils gardent leur ordre :

| Prédéfini | Ce que OneUptime en fait |
| --- | --- |
| Le statut nouveau | Les nouveaux dossiers commencent dans ce statut |
| Le statut pris en charge | L'atteindre enregistre le moment de la prise en charge du dossier, et **Rouvrir** y ramène un dossier fermé |
| Le statut confiné | L'atteindre enregistre le moment où le dossier a été confiné |
| Le statut fermé | **Fermer le dossier** y place un dossier, avec un verdict |
| Les priorités Critique, Élevé, Medium, Low et Informatifs | Une détection ouvre son dossier à la priorité de sa gravité, et un dossier ouvert par quelqu'un commence à Medium |

- L'emplacement d'un statut décide de ce que compte un dossier qui s'y trouve, comme le montre la colonne **Compte comme** : à partir du statut pris en charge, pris en charge ; à partir du statut confiné, confiné ; à partir du statut fermé, fermé. Un statut que vous ajoutez se place juste au-dessus du statut fermé, et faire passer un dossier dans un statut qui le ferme demande d'abord un verdict.
- Le rang d'une priorité indique son urgence, la plus urgente en premier : **Pour les dossiers d'au moins**, les choix de notification et les règles Slack, Microsoft Teams, Mattermost et Matrix lisent cet ordre. Une priorité que vous ajoutez se place à la fin, et la colonne **Gravité de la détection** indique quelles détections ouvrent leurs dossiers à chaque priorité prédéfinie.

Pour ne plus utiliser un statut ou une priorité à vous, utilisez **Archiver** sur sa ligne. Plus personne ne peut le choisir, et l'API, Terraform et MCP le refusent, mais les dossiers qui l'ont le gardent, et vous pouvez toujours filtrer dessus. Les valeurs archivées sont listées dans la section repliée **Statuts de dossier archivés** ou **Priorités de dossier archivées** sous le tableau, où **Désarchiver** en rétablit une. **Supprimer** est refusé tant que des dossiers ont la valeur ou qu'un playbook part de la priorité.

## Objectifs de réponse

Un objectif de réponse fixe la rapidité avec laquelle un dossier doit être traité : **Prise en compte sous**, combien de temps un nouveau dossier peut attendre que quelqu'un le prenne en compte, et **Confinement sous**, combien de temps il peut mettre à être confiné ou fermé. Chaque priorité de dossier a les siens, sous **Produits → Événements de sécurité → Paramètres → Objectifs de réponse** : le bouton **Modifier** sur la ligne d'une priorité fixe ses deux objectifs, en minutes, en heures ou en jours, jusqu'à un an, et un objectif vide signifie aucun objectif. Les priorités d'un nouveau projet commencent avec ceux-ci :

| Priorité | Prise en compte sous | Confinement sous |
| --- | --- | --- |
| Critical | 15 minutes | 4 heures |
| High | 1 heure | 1 jour |
| Medium | 12 heures | 3 jours |
| Low | 1 jour | 7 jours |
| Informational | Aucun objectif | Aucun objectif |

Un projet créé avant les objectifs de réponse n'en a aucun tant que personne ne les fixe.

- Les échéances d'un dossier sont fixées à son ouverture, d'après les objectifs de sa priorité. Un objectif modifié plus tard s'applique aux dossiers ouverts ensuite.
- Un dossier est pris en compte dès que quelqu'un s'en charge : une personne lui est attribuée, ou il passe à un statut qui compte comme pris en compte. Il est confiné dès qu'il atteint un statut qui compte comme confiné, ou qu'il est fermé.
- Quand la priorité d'un dossier change, un objectif qu'il a atteint ou manqué reste tel quel. Une priorité plus haute rapproche une échéance : le nouvel objectif compte à partir du changement, sauf si l'ancienne échéance arrive avant. Une priorité plus basse la repousse, sans jamais l'avancer : le nouvel objectif compte à partir de l'ouverture du dossier. Une priorité sans objectif garde l'échéance d'un dossier relevé et efface celle d'un dossier abaissé.
- Un dossier fermé, rouvert avant d'avoir jamais été confiné, reçoit une nouvelle échéance de confinement, comptée à partir de la réouverture.
- Dans le dernier cinquième d'un objectif, le dossier est sur le point de le manquer : les personnes qui s'en occupent sont prévenues, puis de nouveau quand il est manqué. Voir [Notifications](#notifications).

Où les objectifs apparaissent :

- L'en-tête du dossier nomme le prochain objectif et le temps qui reste, ou depuis combien de temps il est dépassé : en gris tant qu'il reste du temps, en ambre dans son dernier cinquième, en rouge une fois manqué.
- Sur la **Vue d'ensemble** du dossier, sous **Délai de prise en compte** et **Délai de confinement** : où en est le dossier par rapport à chaque objectif, ou de combien il l'a dépassé.
- Dans les listes de la file : la ligne sous la priorité de chaque dossier, et une colonne **Échéance** que vous pouvez afficher et utiliser pour trier. Tant que la colonne est affichée, la ligne sous la priorité disparaît. Les listes ne les affichent que lorsqu'une priorité du projet a un objectif.

## Champs personnalisés, modèles de notes et numérotation

Trois autres paramètres rendent les dossiers propres à votre projet, sous **Produits → Événements de sécurité → Paramètres** :

- **Champs personnalisés** : les champs que votre équipe remplit dans chaque dossier, comme l'unité commerciale qu'il concerne ou son ticket dans un autre outil. Un champ contient du texte, un nombre, une date, un oui ou un non, un choix dans une liste ou un fichier. La page **Champs personnalisés** d'un dossier, sous **Avancé**, liste chaque champ avec la valeur du dossier, et **Modifier les champs** les modifie. Dans les listes de la file, chaque champ est une colonne que vous pouvez afficher dans **Colonnes**.
- **Modèles de notes** : du texte prêt à l'emploi pour les notes que votre équipe rédige dossier après dossier, comme une liste de contrôle du confinement ou une passation à l'équipe suivante. Dans les **Notes privées** d'un dossier, le menu **Modèles** de l'éditeur en place un dans la note, à modifier avant de la publier, et **Gérer les modèles** ouvre la liste.
- **Numérotation** : le texte placé devant les numéros de dossier, `CASE-` dans `CASE-42` sauf si vous choisissez le vôtre, et le numéro que reçoit le prochain dossier. Vous venez d'un autre outil ? Commencez après son dernier numéro de dossier, pour qu'un numéro ne désigne jamais deux dossiers. Un nouveau préfixe ou un nouveau début ne s'applique qu'aux nouveaux dossiers, et un début doit être supérieur au plus grand numéro utilisé jusqu'ici.

Un Administrateur de la sécurité gère les champs personnalisés et les modèles de notes, et un Membre de la sécurité remplit les champs d'un dossier ; sur OneUptime Cloud, ils nécessitent le forfait Growth ou supérieur. La numérotation est définie par un Propriétaire du projet ou un Administrateur du projet, comme pour les incidents et les alertes.

## Notifications

OneUptime prévient les personnes concernées de sept choses sur un dossier. Personne n'a rien à configurer : un projet qui a seulement cliqué sur **Activer les recommandations** est prévenu de ses dossiers de priorité Élevé et Critique par e-mail et par push.

| Notification | Qui est prévenu | Par défaut |
| --- | --- | --- |
| Nouveau dossier de sécurité | Toutes les personnes qui peuvent voir les dossiers du projet, quand un dossier s'ouvre ou monte en priorité, à partir de la priorité qu'elles ont choisie | Par e-mail et par push, pour les dossiers de priorité Élevé et Critique |
| Dossier de sécurité qui m'est attribué | La personne à qui le dossier est attribué, et les membres de l'équipe à laquelle il est attribué | Par e-mail et par push |
| Étape de playbook en attente de mon approbation | Les personnes du dossier qui peuvent approuver l'étape : la personne à qui il est attribué et les membres de son équipe. Quand aucune d'elles ne peut l'approuver, toutes les personnes du projet qui le peuvent | Par e-mail et par push |
| Objectif de réponse d'un dossier de sécurité | Les personnes qui s'occupent du dossier : la personne à qui il est attribué et les membres de son équipe. Quand personne ne s'en occupe, ou qu'aucune de ces personnes ne peut le voir, les personnes prévenues des nouveaux dossiers de sa priorité | Par e-mail et par push |
| Tâche d'un dossier de sécurité qui m'est attribuée | La personne à qui une tâche du dossier est confiée, sauf si elle l'a prise elle-même | Par e-mail et par push |
| Étape d'un dossier de sécurité qui ne tient plus | Les personnes qui s'occupent du dossier, quand une étape que OneUptime a vue faite ne tient plus : la personne à qui il est attribué et les membres de son équipe. Quand personne ne s'en occupe, ou qu'aucune de ces personnes ne peut le voir, les personnes prévenues des nouveaux dossiers à sa priorité | Par e-mail et par push |
| OneUptime AI a confié un dossier de sécurité à des personnes | Les personnes qui s'occupent du dossier, quand OneUptime AI cesse de le traiter et dit pourquoi : la personne à qui il est attribué et les membres de son équipe. Quand personne ne s'en occupe, ou qu'aucune de ces personnes ne peut le voir, les personnes prévenues des nouveaux dossiers à sa priorité | Par e-mail et par push |

- Seules les personnes qui peuvent voir le dossier en sont prévenues : Propriétaire du projet, Administrateur du projet, et les rôles Administrateur de la sécurité, Membre de la sécurité et Lecteur de la sécurité. Un rôle limité à certaines étiquettes n'est prévenu que des dossiers qui portent ces étiquettes.
- Personne n'est prévenu de ce qu'il a fait lui-même : la personne qui ouvre un dossier à la main, l'attribue ou lance une exécution n'en reçoit pas de notification.
- Chaque personne n'est prévenue qu'une fois d'un dossier. Un dossier qui s'ouvre en Medium puis monte à Critique atteint, quand il monte, les personnes qui ont choisi Élevé et Critique ou Critique uniquement, mais pas de nouveau celles qui ont choisi Moyen et au-dessus, déjà prévenues à son ouverture.
- L'attaque de test lancée avec **Envoyer une attaque de test** ouvre un dossier qui ne prévient personne.
- Avec **Laisser OneUptime AI répondre en premier** activé, un nouveau dossier en dessous de la priorité choisie attend OneUptime AI : les personnes n'en sont prévenues qu'une fois que OneUptime AI a besoin d'elles, tout de suite et avec la raison. Voir [Laisser OneUptime AI répondre en premier](/docs/telemetry/security-ai#laisser-oneuptime-ai-répondre-en-premier).
- Un dossier Critique et une étape en attente d'approbation sont envoyés aussitôt, jamais retenus dans un [récapitulatif par e-mail](/docs/emails/notification-rollup). De même pour un objectif de réponse sur le point d'être manqué, ou manqué, pour une étape qui ne tient plus, et pour un dossier que OneUptime AI a confié à des personnes.
- Les heures de ces notifications, comme l'échéance d'un objectif de réponse, sont dans votre propre fuseau horaire et au format de l'heure que vous avez choisi dans [votre profil](/docs/introduction/your-account#modifier-vos-informations).
- La **Chronologie** du dossier indique qui a été prévenu, et quand.

### Choisir ce dont vous êtes prévenu

Chaque personne choisit pour elle-même, dans **Paramètres utilisateur → Paramètres de notification → Sécurité** : les canaux de chaque notification (e-mail, SMS, appel, push, Telegram, Slack, Microsoft Teams, Mattermost ou webhook), et, sous **Nouveau dossier de sécurité**, la priorité à partir de laquelle elle est prévenue :

| Choix | Prévient des dossiers de priorité |
| --- | --- |
| Critique uniquement | Critique |
| Élevé et au-dessus | Critique et Élevé (le choix par défaut) |
| Moyen et au-dessus | Critique, Élevé et Medium |
| Faible et au-dessus | Toutes sauf Informatifs |
| Tous les dossiers | Toutes |

Les choix suivent les priorités de dossier du projet, sous leurs propres noms : voici ceux d'un nouveau projet.

Aucun message WhatsApp n'est envoyé pour les dossiers de sécurité. Une notification push ouvre le dossier dans l'application OneUptime On-Call (1.7.0 ou ultérieure), où vous pouvez approuver ou rejeter une étape de playbook en attente, prendre le dossier en charge et le fermer. Son lien ouvre le dossier dans le navigateur. Une notification push sur une étape en attente de votre approbation ouvre cette approbation même, avec ses preuves ; si quelqu'un l'a décidée entre-temps, le dossier indique qui, quand et comment l'étape s'est déroulée.

Une étape en attente de votre approbation vous arrive dans Slack ou Microsoft Teams sous forme d'un message depuis lequel vous pouvez l'approuver, et son e-mail dit ce que l'étape va faire et pourquoi : voir [Approuver depuis Slack et Microsoft Teams](#approuver-depuis-slack-et-microsoft-teams).

### Publier dans des canaux Slack, Microsoft Teams, Mattermost et Matrix

Pour publier dans un canal, ajoutez une règle sous **Produits → Événements de sécurité → Espace de travail → Slack** (ou **Microsoft Teams**, **Mattermost** ou **Matrix**). Si aucun n'est connecté, la seule entrée de la section est **Connecter un espace de travail**. Une règle nomme les canaux où publier (et, dans Microsoft Teams, les conversations) et, si vous le souhaitez, les dossiers qu'elle concerne :

| Condition | Correspond à |
| --- | --- |
| Priorité du dossier de sécurité | L'une des priorités de dossier du projet, comme Critique ou Élevé |
| Titre du dossier de sécurité, Description du dossier de sécurité | Un texte que le titre ou la description du dossier contient, par lequel il commence ou par lequel il se termine |
| Statut du dossier de sécurité | L'un des statuts de dossier du projet, comme Nouveau ou Fermé |
| Source du dossier de sécurité | Règle de détection, Threat Intel, Connected Product, Risque des entités, Sécurité des données ou Manuel |
| Étiquettes du dossier de sécurité | Les étiquettes du dossier |

Chaque notification, sauf celle d'une tâche, est publiée dans les canaux de toutes les règles auxquelles le dossier correspond à ce moment-là. Une règle où **Priorité du dossier de sécurité** contient l'une des valeurs **Critique** et **Élevé** publie les dossiers Élevé et Critique dès leur ouverture, et un dossier Medium quand il monte à Élevé. Un dossier de sécurité n'a jamais de canal à lui.

L'étape **Mises à jour** d'une règle choisit lesquelles de ces notifications elle publie : **Nouveaux dossiers et hausses de priorité**, **Attributions**, **Approbations demandées**, **Objectifs de réponse** et **Dossiers confiés à des personnes par OneUptime AI**, une case chacune sous **Choisir les mises à jour**. **Mises à jour clés uniquement** les publie toutes sauf les attributions, pour un canal qui ne doit entendre que ce sur quoi quelqu'un doit agir. Une règle enregistrée avant l'étape, comme une nouvelle règle, publie toutes les notifications.

## Playbooks

Un playbook est une liste d'étapes qui s'exécutent sur un dossier. Créez-en un sous **Produits → Événements de sécurité → Playbooks**, à partir d'un modèle ou de zéro, et ajoutez ses étapes sur sa page. Un projet sans playbook voit les modèles à la place d'une liste vide ; dès qu'il a des playbooks, **Créer à partir d'un modèle** sur la liste les ouvre, avec **Ajouté** sur ceux que le projet a déjà.

### Quand un playbook s'exécute

| Exécutions | Quand |
| --- | --- |
| Dossier ouvert | Une fois, à l'ouverture d'un dossier |
| Détection ajoutée | Chaque fois qu'une nouvelle détection rejoint un dossier ouvert |
| Qualifié probablement malveillant | Une fois, quand la qualification de OneUptime AI lit le dossier comme Probablement malveillant |
| Manuel | Seulement quand quelqu'un l'exécute depuis un dossier |

Tout playbook activé peut aussi être lancé à la main, avec **Exécuter le playbook** sur un dossier. Un playbook qui s'exécute de lui-même peut être restreint :

- **Pour les dossiers d'au moins** : seulement les dossiers de cette priorité ou d'une priorité supérieure.
- **Seulement pour les détections de** : seulement quand la détection à l'origine du dossier vient de cette source.
- **Seulement pour ces règles de détection** : seulement quand elle vient de l'une de ces règles.

Un playbook désactivé ne s'exécute ni de lui-même ni à la main.

OneUptime garde avec le dossier ce que celui-ci doit lancer. Si la base de données ne répond pas ou si le serveur redémarre à ce moment-là, il réessaie pendant environ 40 minutes, et chaque playbook ne se lance malgré tout qu'une fois. Un playbook qui n'a pas pu être lancé est nommé dans la **Chronologie** du dossier : lancez-le avec **Exécuter le playbook**.

### Étapes

| Catégorie | Étape | Ce qu'elle fait |
| --- | --- | --- |
| Dossier | Attribuer le dossier | Confie le dossier à une personne, à une équipe, ou aux deux |
| Dossier | Définir la priorité | Relève ou abaisse la priorité du dossier |
| Dossier | Définir le statut | Fait passer le dossier à un autre statut du projet, avec le verdict de votre choix quand ce statut le ferme |
| Dossier | Ajouter une note | Écrit une note sur le dossier, comme du contexte pour l'analyste |
| Dossier | Ajouter des étiquettes | Applique des étiquettes au dossier |
| Dossier | Ajouter des tâches | Ajoute des tâches à la liste de contrôle du dossier, pour une personne ou pour qui traite le dossier |
| Investigation | Vérifier les entités dans le renseignement sur les menaces | Recherche chaque entité dans votre renseignement sur les menaces, et peut relever la priorité en cas de correspondance |
| Investigation | Rechercher l'activité des entités | Compte les événements de sécurité de chaque entité sur une fenêtre récente, et consigne le résultat sur le dossier |
| Investigation | Préserver les preuves | Conserve les événements derrière les détections du dossier et les enregistrements de session de ses requêtes, et consigne leurs traces et exceptions sur le dossier |
| Notification | Envoyer un e-mail aux personnes | Envoie par e-mail à des utilisateurs et des équipes un résumé du dossier, avec un lien vers celui-ci |
| Notification | Notifier les propriétaires des magasins de données | Envoie par e-mail aux propriétaires de chaque magasin de données concerné par le dossier un lien vers celui-ci |
| Notification | Publier dans Slack | Publie un résumé du dossier dans un canal Slack |
| Notification | Publier dans Microsoft Teams | Publie un résumé du dossier dans un canal Microsoft Teams |
| Notification | Publier une annonce sur la page de statut | Publie une annonce que vous avez rédigée sur les pages de statut de votre choix |
| Escalade | Alerter l'astreinte | Exécute une politique d'astreinte |
| Escalade | Déclarer un incident | Ouvre un incident OneUptime lié au dossier |
| Confinement | Suspendre l'utilisateur dans Okta | Suspend dans Okta l'utilisateur sur lequel porte le dossier |
| Confinement | Mettre fin aux sessions Okta de l'utilisateur | Déconnecte d'Okta l'utilisateur sur lequel porte le dossier et révoque ses jetons |
| Confinement | Confiner l'hôte dans CrowdStrike | Applique le confinement réseau à l'hôte sur lequel porte le dossier avec CrowdStrike Falcon |
| Confinement | Isoler l'appareil dans Microsoft Defender | Isole l'hôte sur lequel porte le dossier avec Microsoft Defender for Endpoint |
| Confinement | Mettre le conteneur en quarantaine dans NeuVector | Met en quarantaine dans NeuVector le conteneur ou le pod Kubernetes sur lequel porte le dossier, en bloquant tout trafic réseau |
| Confinement | Désactiver l'utilisateur dans Microsoft Entra ID | Désactive dans Microsoft Entra ID le compte de l'utilisateur sur lequel porte le dossier |
| Confinement | Déconnecter l'utilisateur de Microsoft Entra ID | Déconnecte partout de Microsoft Entra ID l'utilisateur sur lequel porte le dossier et révoque ses jetons d'actualisation |
| Confinement | Suspendre l'utilisateur dans Google Workspace | Suspend dans Google Workspace l'utilisateur sur lequel porte le dossier |
| Confinement | Déconnecter l'utilisateur de Google Workspace | Déconnecte de Google Workspace l'utilisateur sur lequel porte le dossier, sur chaque navigateur et appareil |
| Confinement | Réactiver l'utilisateur dans Okta | Lève dans Okta la suspension de l'utilisateur sur lequel porte le dossier |
| Confinement | Lever le confinement dans CrowdStrike | Lève le confinement réseau appliqué par CrowdStrike Falcon à l'hôte sur lequel porte le dossier |
| Confinement | Libérer l'appareil dans Microsoft Defender | Libère de l'isolement dans Microsoft Defender for Endpoint l'hôte sur lequel porte le dossier |
| Confinement | Libérer le conteneur dans NeuVector | Libère de la quarantaine NeuVector le conteneur ou le pod Kubernetes sur lequel porte le dossier |
| Confinement | Activer l'utilisateur dans Microsoft Entra ID | Réactive dans Microsoft Entra ID le compte de l'utilisateur sur lequel porte le dossier |
| Confinement | Réactiver l'utilisateur dans Google Workspace | Lève dans Google Workspace la suspension de l'utilisateur sur lequel porte le dossier |
| Confinement | Bloquer l'accès public aux magasins de données | Bloque l'accès public à chaque bucket ou compte de stockage sur lequel porte le dossier, via sa connexion cloud |
| Confinement | Révoquer le partage des magasins de données | Cesse de partager hors de vos comptes les instantanés de chaque base de données sur laquelle porte le dossier, via sa connexion cloud |
| Confinement | Bloquer l'adresse | Bloque l'adresse sur laquelle porte le dossier, ou la soumet à un défi, sur chaque destination qui applique votre liste de blocage |
| Confinement | Lever le blocage de l'adresse | Lève le blocage de l'adresse sur laquelle porte le dossier |
| Automatisation | Envoyer un webhook | Envoie le dossier en JSON à une URL |
| Automatisation | Exécuter un flux de travail | Lance un flux de travail OneUptime avec le dossier en entrée |
| Automatisation | Exécuter un runbook | Lance l'un de vos runbooks OneUptime avec le dossier en entrée |
| Automatisation | Corriger le code avec l'IA | Demande à OneUptime AI une pull request qui corrige les exceptions levées par les requêtes du dossier |
| Contrôle du déroulement | Arrêter l'exécution | Met fin à l'exécution à cet endroit, comme réussie : les étapes suivantes ne s'exécutent pas |

Un playbook compte au plus 25 étapes. Elles s'exécutent dans l'ordre, chacune une fois la précédente terminée. Chaque étape peut aussi :

- **Approbation requise** : arrêter l'exécution avant l'étape jusqu'à ce que quelqu'un l'approuve sur le dossier. Les dix étapes qui coupent l'accès à quelqu'un s'arrêtent toujours ainsi, sauf si un Administrateur de la sécurité désactive ce réglage. **Run a runbook**, **Post a status page announcement** et les deux étapes de magasin de données commencent avec ce réglage activé, car elles exécutent des commandes sur vos systèmes, s'adressent à vos clients ou modifient les paramètres d'un cloud ; la personne qui ajoute l'étape peut le désactiver.
- **Exécuter cette étape** : **Toujours**, ou seulement après des résultats d'étapes précédentes, par exemple quand **Vérifier les entités dans le renseignement sur les menaces** trouve une entité connue comme malveillante ; voir [Bifurquer selon le résultat d'une étape](#bifurquer-selon-le-résultat-dune-étape).
- **Continuer en cas d'échec** : exécuter l'étape suivante même si celle-ci échoue. Sans ce réglage, une étape en échec arrête l'exécution. Ce réglage se trouve sous **Plus de champs**, avec **Exécuter cette étape**.

### Bifurquer selon le résultat d'une étape

**Exécuter cette étape** fait attendre à une étape la façon dont une étape précédente s'est terminée. Chaque étape précédente propose ses résultats :

| Une étape précédente | Ses résultats |
| --- | --- |
| Vérifier les entités dans le renseignement sur les menaces | A trouvé une entité connue comme malveillante, ou n'a rien trouvé de connu comme malveillant |
| Rechercher l'activité des entités | A trouvé de l'activité, ou n'a trouvé aucune activité |
| Toute autre étape | A réussi, et a échoué quand **Continuer en cas d'échec** y est activé |

Deux étapes qui attendent des résultats opposés d'une même étape forment un si et un sinon : suspendre un utilisateur seulement quand le renseignement sur les menaces le connaît, et sinon ajouter une tâche pour confirmer la connexion avec lui. Quand l'étape attendue se termine autrement, l'étape qui attend est sautée, et l'exécution indique pourquoi sous elle ; il en va de même pour une étape qui attend une étape sautée. La carte d'une étape indique ce qu'elle attend, et une étape qu'une autre attend ne peut être ni déplacée sous celle-ci ni supprimée tant que celle-ci ne s'exécute pas autrement. Le modèle **Escalader les indicateurs malveillants connus** ne relève la priorité et le statut d'un dossier qu'en cas de correspondance du renseignement sur les menaces, et une étape enregistrée avec l'ancien interrupteur du renseignement sur les menaces le garde sous la forme **Seulement si une vérification antérieure du renseignement sur les menaces a trouvé une entité connue comme malveillante**.

Une étape peut attendre jusqu'à cinq résultats : choisissez chacun dans **Exécuter cette étape**, et **Exécuter quand** demande comment les lire, **Quand tous se sont produits** ou **Quand l'un d'eux s'est produit**. Suspendre un utilisateur seulement quand le renseignement sur les menaces le connaît et que son activité a été trouvée, ou appeler l'astreinte quand l'une ou l'autre recherche a trouvé quelque chose. Une étape qui attend tous ses résultats ne peut pas attendre deux résultats d'une même étape, comme trouvé et rien trouvé, puisqu'aucune exécution n'a les deux.

### Arrêter l'exécution

**Arrêter l'exécution**, sous **Contrôle du déroulement**, met fin à l'exécution là où elle en est, comme réussie : les étapes suivantes sont sautées, chacune indiquant où l'exécution s'est arrêtée, et l'exécution réussit. Avec **Exécuter cette étape**, elle ne s'arrête qu'après un résultat : s'arrêter quand le renseignement sur les menaces n'a rien trouvé de connu comme malveillant, et sinon laisser s'exécuter les étapes de confinement en dessous. Ce que vous écrivez dans **Raison de l'arrêt** est indiqué dans la chronologie du dossier quand l'exécution s'arrête là. Elle n'a rien à approuver et n'échoue jamais : elle n'a donc ni **Approbation requise** ni **Continuer en cas d'échec**, et aucune étape ne peut l'attendre. Une étape d'arrêt qui s'exécute toujours termine chaque exécution : elle ne peut donc être que la dernière étape.

### Envoyer un webhook

**Envoyer un webhook** envoie le dossier en JSON à son **URL du webhook**, signé pour que le destinataire puisse vérifier qu'il vient de OneUptime. Un destinataire dont le certificat est auto-signé, ou signé par votre propre AC, est refusé tant que l'étape ne lui fait pas confiance : rien n'est envoyé, et l'étape échoue en disant quoi changer. Sous **Plus de champs**, collez le certificat qui l'a signé dans **Certificat de l'AC** : celui de l'AC, ou celui du destinataire lui-même s'il est auto-signé. L'étape vérifie alors le certificat du destinataire par rapport à lui, nom d'hôte et dates de validité compris, si bien qu'un serveur qui se fait seulement passer pour le destinataire est toujours refusé. N'activez **Autoriser les certificats auto-signés** que si vous ne pouvez pas en coller un : l'étape ne vérifie alors aucun certificat, si bien que toute personne sur le chemin réseau pourrait lire le dossier et modifier la réponse. Les deux sont désactivés par défaut, et l'un comme l'autre ne s'applique qu'à la requête de cette étape, jamais à une autre étape, à une autre requête de OneUptime ni à la connexion à un proxy sortant. Un destinataire doté d'un tel certificat se trouve généralement sur votre propre réseau, qu'un playbook n'atteint que si un administrateur auto-hébergé autorise les adresses de réseau privé pour les webhooks : voir [Webhooks et flux de travail](/docs/self-hosted/private-network-access#webhooks-et-flux-de-travail).

Chaque requête porte `X-OneUptime-Signature` : `sha256=` suivi du HMAC-SHA256 du corps brut, en hexadécimal, calculé avec le secret propre à l'étape. Vous voyez ce secret une seule fois : quand vous enregistrez une nouvelle étape, ou la première fois que vous ouvrez **Secret de signature** dans le menu de l'étape. Donnez-le au destinataire et faites-lui vérifier l'en-tête avant de faire confiance à une requête : [Webhooks](/docs/notifications/notification-methods#webhooks) montre la vérification en code. Ensuite, **Secret de signature** indique comment le secret se termine, et **Renouveler le secret** en crée un nouveau, qui signe toutes les requêtes à partir de ce moment. Seules les personnes qui peuvent modifier le playbook peuvent l'ouvrir ou le renouveler.

### Répondre avec OneUptime

Quatre étapes agissent par le reste de OneUptime plutôt que par un produit connecté :

- **Run a runbook** lance l'un de vos [runbooks](/docs/runbooks/index) avec le dossier en entrée, qu'une étape Bash lit sous forme de variables d'environnement (voir [Appeler le webhook](/docs/runbooks/triggers#appeler-le-webhook)). `ONEUPTIME_INPUT_IP`, `ONEUPTIME_INPUT_USER` et `ONEUPTIME_INPUT_HOST` sont l'adresse, l'utilisateur et l'hôte sur lesquels porte le dossier, choisis selon la même règle qu'une étape de confinement, et vides lorsqu'il n'en concerne aucun. `ONEUPTIME_INPUT_IPS`, `ONEUPTIME_INPUT_USERS` et `ONEUPTIME_INPUT_HOSTS` listent en JSON tous ceux que le dossier nomme, et `ONEUPTIME_INPUT_CASE_NUMBER`, `ONEUPTIME_INPUT_CASE_TITLE` et `ONEUPTIME_INPUT_CASE_URL` indiquent de quel dossier il s'agit. Un utilisateur ou un hôte protégé n'en fait jamais partie. L'exécution du runbook indique qu'elle a été lancée par **Security playbook**, pour le dossier.
- **Preserve the evidence** conserve sur la page **Preuves** du dossier le dernier événement de chacune de ses détections, jusqu'à 100, tel qu'il est maintenant, conserve les enregistrements de session des requêtes derrière le dossier au-delà de leur rétention, et écrit sur le dossier une note qui renvoie à la trace de chaque requête, à chaque enregistrement et à chaque exception. Les journaux et les traces ne peuvent pas être conservés plus longtemps que le projet ne garde la télémétrie : exportez donc avant ce dont vous avez besoin.
- **Post a status page announcement** publie ce que vous avez écrit, tel que vous l'avez écrit, sur les pages de statut de votre choix. Rien du dossier n'y est ajouté. Leurs abonnés ne sont prévenus que si **Notifier les abonnés** est activé.
- **Fix the code with AI** demande à OneUptime AI, pour chaque exception levée par les requêtes du dossier, jusqu'à trois, une pull request qui la corrige. L'étape nécessite OneUptime AI activé, un dépôt contenant le code connecté via la GitHub App, et un Runner. Sans eux, l'étape est ignorée et indique ce qui manque. Chaque pull request est conservée dans le dossier, et l'étape de correction du Plan de réponse vérifie si elle a été mise en production et si l'attaque est refusée depuis : voir [Comment OneUptime vérifie une étape](#comment-oneuptime-vérifie-une-étape). Sur un dossier de sécurité des données, elle corrige plutôt les problèmes du dossier dans le code, chacun demandé comme **Corriger avec l'IA** le demande : l'unique pull request qui corrige la cause des problèmes venus d'une même erreur, et pour chaque autre problème, jusqu'à cinq, une pull request à part dans le dépôt où se trouve le code qui déclare son magasin de données, ou, pour une fuite dans la télémétrie d'un service, l'unique pull request du service pour ses fuites, dans le dépôt où elles sont écrites. Un magasin créé dans la console n'a pas de code à corriger : l'étape le laisse à une personne, et dit pourquoi. Elle ne modifie jamais un magasin via sa connexion cloud (voir [Problèmes d'une même cause](/docs/data-security/checks-and-issues#problèmes-dune-même-cause)).

### Confinement

Les étapes de confinement agissent via une connexion qui a besoin de plus qu'un accès en lecture : une [connexion d'événements de sécurité](/docs/telemetry/security-events#connecter-un-produit-de-sécurité) au produit, ou la [connexion cloud](/docs/telemetry/cloud-accounts) du magasin de données :

| Étape | Connexion | Ce qu'il faut |
| --- | --- | --- |
| Suspendre l'utilisateur dans Okta, Mettre fin aux sessions Okta de l'utilisateur, Réactiver l'utilisateur dans Okta | Okta System Log | Un jeton d'API autorisé à gérer les utilisateurs |
| Confiner l'hôte dans CrowdStrike, Lever le confinement dans CrowdStrike | CrowdStrike Falcon | Un client API avec le scope Hosts en écriture |
| Isoler l'appareil dans Microsoft Defender, Libérer l'appareil dans Microsoft Defender | Microsoft Defender XDR | Une application avec l'autorisation Machine.Isolate |
| Mettre le conteneur en quarantaine dans NeuVector, Libérer le conteneur dans NeuVector | NeuVector | Une URL de contrôleur et une clé API ou un compte utilisateur autorisé à consulter et mettre en quarantaine les workloads |
| Désactiver l'utilisateur dans Microsoft Entra ID, Déconnecter l'utilisateur de Microsoft Entra ID, Activer l'utilisateur dans Microsoft Entra ID | Microsoft Entra ID | Une application avec les autorisations d'application User.Read.All, User.EnableDisableAccount.All et User.RevokeSessions.All |
| Suspendre l'utilisateur dans Google Workspace, Déconnecter l'utilisateur de Google Workspace, Réactiver l'utilisateur dans Google Workspace | Google Workspace | Une délégation au niveau du domaine avec les champs d'application admin.directory.user et admin.directory.user.security, pour un administrateur qui gère l'utilisateur |
| Bloquer l'accès public aux magasins de données, Révoquer le partage des magasins de données | La connexion cloud du magasin de données | **Réponse de sécurité des données** activé, et sa commande de configuration exécutée à nouveau |

Une étape portant sur un utilisateur ou un hôte n'agit que sur les utilisateurs ou hôtes sur lesquels porte le dossier, jamais sur tous ceux que le dossier nomme :

- La valeur selon laquelle une détection du dossier est regroupée, comme le compte selon lequel regroupe une règle de voyage impossible, ou l'hôte que nomme l'alerte d'un produit connecté.
- Un utilisateur ou un hôte du dossier que votre renseignement sur les menaces connaît comme indicateur.

Un dossier regroupé selon une adresse, comme une attaque par force brute contre votre VPN, ne porte sur aucun des deux : ses étapes de confinement sont sautées, et le compte qu'elle visait et la passerelle qu'elle a atteinte ne sont pas touchés. Une étape agit sur au plus 10 utilisateurs ou hôtes. Elle retrouve chacun dans le produit par son nom, et indique sur l'exécution ce qu'elle a fait de chacun : fait, déjà fait, introuvable, refusé ou protégé. Microsoft Entra ID retrouve un utilisateur par son nom de connexion ou son adresse e-mail, et ne modifie le compte d'un administrateur que pour une application qui détient aussi le rôle Privileged Authentication Administrator ; Google Workspace le retrouve par son adresse principale ou un alias.

**Bloquer l'adresse** et **Lever le blocage de l'adresse** agissent via votre [liste de blocage](#liste-de-blocage), que ses destinations appliquent : elles n'ont donc pas besoin de connexion propre. Elles agissent sur les adresses publiques du dossier selon lesquelles une détection l'a regroupé ou que votre renseignement sur les menaces connaît, 10 au plus, jamais sur une adresse que ses requêtes n'ont fait que revendiquer. L'une de vos propres adresses, comme celle d'un hôte ou d'un équilibreur de charge, est protégée et laissée intacte, avec ce qu'elle est. Le blocage d'un playbook expire : après 24 heures, sauf si l'étape indique 1 heure, 7 jours ou 30 jours. Un blocage que rien n'applique fait échouer l'étape : « Not enforced anywhere: connect Cloudflare, AWS WAF or a firewall. »

Les deux étapes de magasin de données agissent sur les magasins de données sur lesquels porte le dossier, 10 au plus : ceux des problèmes de Sécurité des données qu'il a reçus, et tout magasin de données selon lequel une détection l'a regroupé. Elles ne touchent pas à un magasin de données marqué **Public par conception**, modifient la façon dont un magasin de données est partagé mais jamais ses données, et indiquent sur l'exécution ce qu'elles ont fait de chaque magasin de données (voir [Fermer une exposition](/docs/data-security/integrations#fermer-une-exposition)).

#### Entités protégées

**Entités protégées**, sous **Playbooks** dans le menu, liste les utilisateurs, les hôtes, les conteneurs, les adresses IP, les domaines et les fichiers qu'aucun playbook ne confine et que la liste de blocage ne bloque jamais, comme les comptes d'accès d'urgence, les contrôleurs de domaine, les passerelles VPN, les adresses des bureaux, vos domaines et vos builds. Une valeur correspond quelle que soit sa casse, et `*` remplace n'importe quelle suite de caractères : `svc-*` protège tous les comptes de service. Une entrée d'adresse est une adresse ou une plage, comme `203.0.113.0/24`, qui protège chaque adresse qu'elle contient. Une entrée de domaine, comme `status.acme.com`, n'est jamais bloquée, pas plus qu'un domaine au-dessus d'elle, dont le blocage la bloquerait aussi ; écrivez `*.` devant un domaine, comme `*.acme.com`, pour protéger aussi chaque nom qu'il contient. Une entrée de hachage de fichier, MD5, SHA-1 ou SHA-256, protège ce fichier : listez les hachages des logiciels que vous livrez. Une étape signale un utilisateur ou un hôte protégé comme protégé et n'y touche pas. Ce sont les Administrateurs de la sécurité qui gèrent la liste.

#### Approbation

Les dix étapes qui coupent l'accès à quelqu'un attendent une approbation. Seul un Administrateur de la sécurité peut désactiver **Approbation requise** pour l'une d'elles, et OneUptime enregistre qui l'a fait. L'approbation liste sous **Agir sur** les utilisateurs ou hôtes sur lesquels l'étape agirait, tous cochés : décochez ceux qu'elle doit épargner. Ceux qui sont protégés ne sont pas proposés. La personne qui a lancé une exécution ne peut pas en approuver les étapes : quelqu'un d'autre le fait, mais elle peut toujours les rejeter.

#### Approuver depuis Slack et Microsoft Teams

Une étape en attente d'approbation est un message avec **Approuver**, **Rejeter** et **Ouvrir le dossier** ; lorsqu'elle agit sur plus d'un utilisateur ou hôte, il permet aussi de n'en approuver qu'une partie. Il est envoyé aux canaux et aux chats de chaque règle de dossiers de sécurité dont les **Mises à jour** publient les **Approbations demandées**, et à chaque approbateur qui a choisi Slack ou Microsoft Teams pour **Étape de playbook en attente de mon approbation**, dans la langue de son compte. Il dit ce que l'étape va faire et par quelle connexion, chaque utilisateur ou hôte sur lequel elle agit et pourquoi, les protégés qu'elle épargne, qui ou quoi l'a demandée, les preuves derrière le dossier (jusqu'où sont allées les requêtes derrière lui, ce que sait la threat intel, que rien de ce sur quoi elle agit n'est protégé) et si elle peut être annulée. L'e-mail qui demande l'approbation dit la même chose ; son bouton ouvre l'approbation sur le dossier et ne décide jamais rien, car les scanners de messagerie suivent les liens.

- Pour n'en approuver qu'une partie, la liste des utilisateurs ou hôtes sur lesquels l'étape agirait s'affiche, tous cochés : décochez ceux qu'elle doit épargner. Au moins un reste, sinon rejetez plutôt l'étape.
- Appuyer sur un bouton décide en votre nom, par le compte Slack ou Microsoft Teams que vous avez connecté à OneUptime. Si vous ne l'avez pas encore connecté, il vous est demandé de le connecter, puis d'appuyer à nouveau. Il vous faut un rôle qui peut exécuter des playbooks et pouvoir voir le dossier ; la personne qui a lancé l'exécution ne peut pas l'approuver, mais peut la rejeter. Un refus dit pourquoi : dans Slack, vous seul le voyez.
- OneUptime vérifie que chaque appui vient de Slack ou de Microsoft Teams, et décide une seule fois : un appui répété, renvoyé ou fait sur un message à propos d'une autre étape ne décide rien, et un appui après la décision de quelqu'un indique qui et quand.
- Dès que quelqu'un décide, dans Slack, dans Microsoft Teams, sur le dossier ou dans l'application, chaque copie du message indique qui l'a approuvée ou rejetée et quand, puis comment l'étape s'est déroulée et ce qu'il est advenu de chaque utilisateur ou hôte, sans autre bouton que **Ouvrir le dossier**. La décision est conservée dans la chronologie du dossier, en précisant qu'elle vient de Slack ou de Microsoft Teams, et dans le journal d'audit du projet.

Mattermost reçoit l'approbation sous forme de texte, sans boutons.

#### Annulation

Les étapes d'annulation agissent sur les utilisateurs ou hôtes sur lesquels porte le dossier, comme les étapes qu'elles annulent. Une fois l'exécution arrêtée, un utilisateur, un hôte ou un conteneur confiné a aussi son propre bouton sur son étape : **Réactiver**, **Lever le confinement**, **Libérer**, **Activer** ou **Lever**. Une déconnexion ne peut pas être annulée. Chaque annulation est conservée dans la chronologie du dossier et dans le journal d'audit du projet. Dans l'application OneUptime On-Call, le dossier liste ce que ses playbooks ont confiné, et chacun peut y être annulé.

### Liste de blocage

**Liste de blocage**, sous **Playbooks** dans le menu, liste ce que votre projet bloque, sur un onglet par type, **Adresses**, **Domaines et URL** et **Fichiers** : pourquoi, jusqu'à quand, son dossier et qui ou quoi l'a ajouté. **Bloquer une adresse** bloque une adresse ou une plage pendant 24 heures, sauf si vous choisissez 1 heure, 7 jours ou 30 jours. Seul un Administrateur de la sécurité, un Administrateur du projet ou un Propriétaire du projet peut conserver un blocage jusqu'à ce que quelqu'un le lève, ou bloquer une plage plus large qu'un /24 (un /48 en IPv6), et personne ne bloque une plage plus large qu'un /8 (un /16 en IPv6). **Lever** met fin à un blocage, sur une ligne ou sur plusieurs à la fois, et **Prolonger** repousse sa fin. Un réseau entier soumis à un défi par son ASN depuis **Campagnes** figure aussi sur **Adresses**.

**Bloquer un domaine ou une URL** et **Bloquer un fichier** bloquent sur chaque machine, via une connexion [Microsoft Defender](/docs/integrations/microsoft-defender-xdr) ou [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) dont le blocage est activé : un domaine avec chaque nom qu'il contient, une URL, ou un fichier par son hachage MD5, SHA-1 ou SHA-256, qui est aussi mis en quarantaine sauf si vous désactivez **Mettre en quarantaine**. Un domaine ou une URL est bloqué pendant 7 jours et un fichier pendant 30, sauf si vous choisissez autrement. **Bloquer aussi sur chaque machine**, dans **Bloquer une adresse**, bloque une adresse en périphérie et sur chaque machine, pour un serveur de commande et de contrôle que vos machines contactent. Un blocage que rien de ce que vous avez connecté ne peut appliquer est refusé, avec ce qu'il faut activer.

Les propres adresses de votre projet ne sont jamais bloquées : les entrées d'**Entités protégées**, vos hôtes, nœuds Kubernetes, ressources cloud, équipements réseau et points de terminaison, vos noms d'adresse et vos sondes, les sondes de OneUptime Cloud, les plages qui ne sont pas sur Internet, et le réseau en périphérie placé devant votre application. Les front-ends et les vérifications d'état de Google Cloud, comme `35.191.0.0/16` et `130.211.0.0/22`, depuis lesquels personne d'autre que Google ne se connecte, ne sont jamais bloqués non plus : en bloquer un couperait les visiteurs d'un répartiteur de charge Google Cloud placé devant votre application et ferait échouer ses vérifications d'état, que vous ayez connecté son projet Google Cloud ou non. Vos **Proxys de confiance**, auxquels OneUptime se fie comme aux propres adresses de votre projet, ne sont jamais bloqués non plus : en bloquer un couperait tous ceux dont il transmet le trafic. Un blocage qui en toucherait une est refusé, avec ce qu'est l'adresse, et **Entités protégées** les liste sous **Protection automatique**. Ses propres domaines ne sont jamais bloqués non plus : ceux de OneUptime, de Microsoft Defender et de CrowdStrike Falcon, les hôtes que vérifient vos moniteurs, les domaines de vos pages de statut, vos domaines vérifiés et les noms DNS et zones de vos ressources cloud, ni le hachage d'un fichier vide. Un blocage de l'un d'eux est refusé de la même façon. Quand OneUptime ne peut pas déterminer si une adresse, un domaine ou un fichier est protégé, il ne le bloque pas.

**Appliqué sur** indique chaque endroit où un blocage est appliqué, et s'il y tient. Un pare-feu ou un proxy l'applique en lisant un [flux de liste de blocage](/docs/telemetry/blocklist-feeds), une URL secrète qu'il récupère toutes les quelques minutes. AWS WAF l'applique dans les ACL web que vous choisissez, une fois activé pour une connexion cloud AWS : [Bloquer des adresses dans AWS WAF](/docs/telemetry/cloud-aws-waf-blocklist). Azure WAF et Cloud Armor l'appliquent dans les stratégies que vous choisissez, une fois activé pour une connexion cloud Azure ou Google Cloud : [Bloquer des adresses dans Azure WAF](/docs/telemetry/cloud-azure-waf-blocklist) et [Bloquer des adresses dans Cloud Armor](/docs/telemetry/cloud-armor-blocklist). Les bouncers de CrowdSec appliquent le blocage des adresses et des plages de la liste de blocage, une fois **Bloquer des adresses avec CrowdSec** activé pour une connexion [CrowdSec](/docs/integrations/crowdsec). Tant que rien n'applique la liste de blocage, la page l'indique, et un blocage est enregistré mais ne bloque rien. Chaque blocage, levée et expiration est conservé dans le journal d'audit du projet, et dans la chronologie de son dossier quand il en a un. Un blocage de l'adresse d'un dossier figure aussi dans son **Plan de réponse**, où **Lever** y met fin. Sur [Campagnes](/docs/telemetry/security-events#campaigns), **Bloquer une adresse** sur une ligne bloque l'adresse de cette campagne, **Bloquer des adresses** bloque les lignes que vous sélectionnez, et **Soumettre ce réseau à un défi** soumet à un défi le réseau d'où vient un attaquant qui change d'adresse. Pour bloquer les scanners et la devinette de mots de passe dès leur détection, avant que quiconque trie le dossier, activez une politique de [réponse automatique](/docs/telemetry/security-automatic-response).

### Messages

Une note, un e-mail, une publication Slack et une publication Teams peuvent utiliser les valeurs du dossier :

| Espace réservé | Devient |
| --- | --- |
| `{{case.number}}` | Le numéro du dossier, comme CASE-42 |
| `{{case.title}}` | Le titre du dossier |
| `{{case.priority}}` | La priorité du dossier, telle que votre projet la nomme, comme High |
| `{{case.status}}` | Le statut du dossier, tel que votre projet le nomme, comme Investigating |
| `{{case.assignee}}` | La personne à qui le dossier est assigné |
| `{{case.url}}` | Un lien vers le dossier dans OneUptime |
| `{{case.entities}}` | Les utilisateurs, hôtes et adresses sur lesquels porte le dossier |
| `{{case.detections}}` | Le nombre de détections que contient le dossier |

Un e-mail ou une publication sans message propre envoie un résumé du dossier.

### Exécutions et approbations

Chaque exécution est listée, étape par étape, sur son dossier et sous **Produits → Événements de sécurité → Playbooks → Exécutions** :

| Statut de l'exécution | Signification |
| --- | --- |
| En file d'attente | En attente d'un worker |
| En cours d'exécution | Exécute ses étapes |
| En attente d'approbation | Retenue avant une étape qui demande une approbation |
| En attente de OneUptime AI | Retenue avant une étape **Alerter l'astreinte** pendant que [OneUptime AI répond en premier](/docs/telemetry/security-ai#laisser-oneuptime-ai-répondre-en-premier) à son dossier |
| Réussi | Chaque étape s'est exécutée ou a été sautée, ou une étape **Arrêter l'exécution** y a mis fin |
| Échec | Une étape a échoué et l'exécution s'est arrêtée |
| Annulé | Quelqu'un l'a annulée, ou a rejeté une étape |

Une étape en attente d'approbation affiche **Approuver** et **Rejeter** sur l'exécution, avec un commentaire facultatif. Approuver poursuit l'exécution à partir de cette étape ; rejeter y met fin. La décision, son auteur et son commentaire sont conservés sur l'étape, dans la chronologie du dossier et dans le journal d'audit du projet. La page **Approbations**, sous **Playbooks** dans le menu, liste les exécutions qui attendent une décision et les compte ; **Exécutions** liste toutes les exécutions. Sur **Exécutions**, sur la page d'un playbook et dans les **Playbooks** d'un dossier, chaque exécution tient sur une ligne qui dit jusqu'où elle est allée, ou l'étape où elle s'est arrêtée ; **Afficher les étapes** ouvre ses étapes. Une exécution en attente d'approbation s'ouvre d'elle-même, tout comme l'exécution la plus récente d'un dossier.

Une exécution dont le worker ne donne plus signe de vie, après un redémarrage par exemple, est reprise : une exécution en file d'attente est remise en file au bout de 2 minutes, et une exécution restée muette pendant 30 minutes passe en échec.

## La vue d'ensemble

Le produit s'ouvre sur **Produits → Événements de sécurité → Vue d'ensemble** :

- Les dossiers ouverts qui vous sont assignés, les dossiers ouverts que personne n'a encore pris en charge, et les étapes de playbook en attente d'approbation, chacun ouvrant la page qui les liste.
- **Temps moyen de prise en charge**, **Temps moyen de confinement** et **Temps moyen de clôture**, sur les dossiers ouverts au cours des 30 derniers jours : de l'ouverture d'un dossier à sa prise en charge (assignation à une personne, ou passage à un statut qui compte comme pris en charge), à un statut qui compte comme confiné, et à un statut qui compte comme fermé. Un dossier encore en attente n'est pas compté dans une moyenne.
- Les dossiers ouverts chaque jour sur 30 jours, par priorité, et les détections levées chaque jour sur 14 jours, par source.
- Les dossiers ouverts par priorité et par statut, les entités les plus à risque selon leur score de risque, les détections qui se sont le plus déclenchées, les tactiques ATT&CK à l'origine des dossiers et les verdicts des 30 derniers jours.

Au-dessus, un bandeau montre comment la sécurité est mise en place : ses sources, ses détections, ses dossiers et ses playbooks, chacun avec ses chiffres, et en dessous chaque règle recommandée que votre projet n'a pas encore, avec **Activer**. Un projet qui ne l'a pas encore mise en place y voit **Activer les recommandations** et **Envoyer une attaque de test** ; voir [Bien démarrer avec la sécurité](/docs/telemetry/security-getting-started). Quand rien n'attend personne, la page affiche **Tout est calme**, et les graphiques apparaissent dès qu'il y a quelque chose à représenter.

## Trouver des menaces

- **Risque des entités** classe les utilisateurs, hôtes et adresses selon leur score de risque, les plus à risque d'abord, et **Entités les plus à risque** sur la vue d'ensemble montre le haut de cette même liste. Sélectionnez une entité pour voir pourquoi elle est à risque. Sous la liste, **Rechercher une entité** recherche n'importe quelle valeur dans 30 jours d'événements, un domaine ou un hachage de fichier aussi, et l'ouvre dans **Corréler**.
- **Bibliothèque de règles** propose des règles de détection prêtes à l'emploi, pour les menaces visant les identités, les terminaux, le cloud, le réseau, le web et Kubernetes. Chacune est une règle Sigma écrite pour les champs vers lesquels chaque source connectée est normalisée. Sa ligne indique ce qu'elle détecte, les tactiques et techniques MITRE ATT&CK auxquelles elle se rattache, les événements qu'elle lit et s'il en est arrivé au cours des 7 derniers jours (**Reçus** ou **Non reçus**), ainsi que sa gravité. Filtrez la liste par catégorie, par les données que lisent les règles et selon que vous les avez ajoutées ou non, ou cherchez-y par nom, technique ATT&CK ou gravité ; l'adresse de la page conserve les filtres. Sélectionnez une règle pour voir ses détails : comment commencer à envoyer les événements qu'elle lit, comment elle s'exécute, et sa règle Sigma. **Ajouter** la crée comme l'une de vos règles de détection, activée et ouvrant des dossiers plutôt que des alertes ; modifiez-la sous **Règles de détection** comme n'importe quelle autre. Les règles marquées **Recommandés** trouvent des menaces dans des données que OneUptime a déjà, et un bouton ajoute celles que vous n'avez pas encore.
- **Couverture ATT&CK** liste les tactiques MITRE ATT&CK, chacune avec le nombre de ses techniques que couvrent vos règles activées, et le nombre de techniques en plus pour lesquelles la **Bibliothèque de règles** a des règles. Ouvrez une tactique pour voir ses techniques, ou passez à **Matrice ATT&CK** pour la matrice entière. Sélectionnez une technique pour voir les règles de la bibliothèque qui la couvrent, et ouvrir la **Bibliothèque de règles** sur elles.

## Automatiser

- **Flux de travail** : un dossier ou une note peut lancer un flux de travail quand il est créé, mis à jour ou supprimé. Une étape **Exécuter un flux de travail** lance un flux de travail dont le déclencheur est un webhook.
- **API** : les dossiers, les notes, les tâches, les preuves, les détections, les playbooks, les exécutions, les entités protégées, les blocages ainsi que les priorités et statuts de dossier ont la même API REST que le reste de OneUptime, sous `/security-case`, `/security-case-note`, `/security-case-task`, `/security-case-evidence`, `/security-detection`, `/security-playbook`, `/security-playbook-run`, `/security-protected-entity`, `/security-block`, `/security-case-priority` et `/security-case-status`. Voir [Référence de l'API](/docs/api-reference/api-reference).
- Agents IA : le serveur MCP dispose d'outils pour les dossiers, les notes, les tâches, les preuves, les détections, les playbooks ainsi que les priorités et statuts de dossier. Voir [Serveur MCP](/docs/ai/mcp-server).
- Terraform : les ressources `oneuptime_security_case_priority` et `oneuptime_security_case_status` gèrent sous forme de code les priorités et statuts d'un projet.

## Dépannage

:::details Une règle correspond, mais aucun dossier ne s'ouvre
Vérifiez **Ouvrir un dossier en cas de correspondance** à l'étape **En cas de correspondance** de la règle. Une détection portant sur une entité qui a déjà un dossier ouvert s'ajoute à ce dossier au lieu d'en ouvrir un autre : cherchez-la sous **Détections** dans le dossier ouvert.
:::

:::details Personne n'a été prévenu d'un dossier
Consultez la **Chronologie** du dossier, qui indique qui a été notifié. Une notification **Nouveau dossier de sécurité** va aux personnes dont la priorité choisie est atteinte par le dossier : un dossier Medium ne prévient donc personne qui ait gardé le choix par défaut, **Élevé et au-dessus**. Vérifiez que les personnes qui devraient être prévenues peuvent voir les dossiers de sécurité (avec un rôle de sécurité, ou comme Propriétaire du projet ou Administrateur du projet), et que la notification est activée pour elles dans **Paramètres utilisateur → Paramètres de notification → Sécurité**.
:::

:::details Un dossier n'affiche aucune échéance
Sa priorité n'a pas d'objectif de réponse, ou n'en a reçu un qu'après l'ouverture du dossier : les échéances d'un dossier sont fixées à son ouverture. Le dossier de l'attaque de test n'en a aucune. Voir [Objectifs de réponse](#objectifs-de-réponse).
:::

:::details Une étape indique « OneUptime ne peut pas le dire »
L'étape dit pourquoi, juste à côté. Le plus souvent, votre application n'envoie à OneUptime ni traces ni journaux, ses traces ne portent pas l'adresse du client, ou le projet n'a aucune connexion au produit qui détient le compte ou l'hôte. Voir [Comment OneUptime vérifie une étape](#comment-oneuptime-vérifie-une-étape).
:::

:::details Un playbook ne s'est pas exécuté
Regardez d'abord la **Chronologie** du dossier : un playbook que OneUptime n'a pas pu lancer y est nommé, et vous le lancez avec **Exécuter le playbook**. Vérifiez qu'il est activé, que son réglage **Déclencheur** convient (avec Dossier ouvert, il ne s'exécute qu'une fois, à l'ouverture d'un dossier), et que le dossier remplit ses conditions **Pour les dossiers d'au moins**, **Seulement pour les détections de** et **Seulement pour ces règles de détection**. Un dossier ouvert à la main n'a pas de détection, donc un playbook limité à une source ou à des règles ne s'exécute pas dessus.
:::

:::details Une étape de confinement a échoué
Ouvrez l'exécution sur le dossier : l'étape indique, pour chaque utilisateur ou hôte, si le produit l'a refusé, ne l'a pas trouvé ou n'a pas pu être joint. Vérifiez que l'identifiant de la connexion a le droit d'effectuer la modification, et utilisez **Tester la connexion** dans sa ligne.
:::

:::details Une étape de confinement a été sautée
Le dossier ne porte sur aucun utilisateur ni aucun hôte, seulement sur une adresse par exemple, ou chaque utilisateur ou hôte sur lequel il porte est protégé. Ouvrez l'exécution sur le dossier : l'étape indique la raison.
:::

:::details Une étape qui ne s'exécute qu'après une autre a été sautée
L'étape qu'elle attend s'est terminée autrement, ou a elle-même été sautée : elle n'a rien trouvé de connu comme malveillant, par exemple, alors que l'étape attend une entité connue comme malveillante. Ouvrez l'exécution sur le dossier : l'étape sautée indique quelle étape elle attendait, et quel résultat. Pour la modifier, modifiez l'étape et ouvrez **Plus de champs**.
:::

:::details Une exécution s'est terminée avant ses dernières étapes
Une étape **Arrêter l'exécution** s'est exécutée : le résultat qu'elle attend est arrivé, ou elle s'exécute toujours. Ouvrez l'exécution sur le dossier : les étapes suivantes indiquent où l'exécution s'est arrêtée, et l'étape d'arrêt indique pourquoi si vous lui avez donné une raison. Pour changer quand elle s'arrête, modifiez l'étape et ouvrez **Plus de champs**.
:::

:::details Un statut ou une priorité ne peut être ni supprimé ni archivé
Une valeur prédéfinie peut être renommée et changer de couleur, mais jamais être supprimée ni archivée : son **Archiver** est verrouillé, avec la raison. Une valeur à vous ne peut pas être supprimée tant que des dossiers l'ont ou qu'un playbook part d'elle : déplacez d'abord les dossiers vers une autre, ou archivez-la.
:::

## Étapes suivantes

:::cards
- [Événements de sécurité](/docs/telemetry/security-events): Envoyer des événements, écrire des règles de détection et connecter des produits de sécurité.
- [Renseignement sur les menaces](/docs/telemetry/threat-intelligence): Confronter vos événements à des flux STIX/TAXII.
- [OneUptime AI dans la sécurité](/docs/telemetry/security-ai): Qualifier les dossiers, rédiger des règles de détection et poser des questions sur la sécurité, avec l'IA.
- [Référence des autorisations](/docs/permissions/reference): Les rôles de sécurité, et ce que chacun peut faire.
:::
