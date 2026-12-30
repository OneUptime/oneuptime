# Exceptions

Le suivi des exceptions recueille les erreurs que votre code lève et regroupe chaque occurrence d'une même erreur en une seule exception, avec sa stack trace, sa tendance et les requêtes où elle s'est produite. Traitez-les comme une liste de tâches : corrigez, résolvez ou archivez le bruit, et laissez l'IA ouvrir une pull request pour celles qu'elle sait corriger.

:::cards
- [D'où viennent les exceptions](#doù-viennent-les-exceptions): Des spans et des journaux que vos services envoient déjà.
- [Trier la liste](#trier-la-liste): Le non résolu d'abord, le bruit masqué.
- [La page d'une exception](#la-page-dune-exception): Stack trace, occurrences et contexte.
- [La corriger avec l'IA](#la-corriger-avec-lia): Une pull request avec le correctif, ou un test de régression.
- [Trouver et corriger les exceptions nouvelles ou en hausse avec l'IA](#trouver-et-corriger-les-exceptions-nouvelles-ou-en-hausse-avec-lia): Des pull requests pour les exceptions qu'OneUptime trouve.
:::

## D'où viennent les exceptions

Vous n'envoyez pas les exceptions à part. OneUptime les trouve dans la télémétrie que vos services envoient déjà :

- un événement d'exception sur un span, c'est-à-dire ce qu'écrit `recordException()` d'OpenTelemetry ;
- un journal avec les attributs `exception.type`, `exception.message` ou `exception.stacktrace` ;
- un journal de gravité Error ou Fatal dont le message contient une stack trace, quand le journal n'a pas été écrit à l'intérieur d'un span (le span la signale déjà).

Chaque occurrence est regroupée avec les précédentes de la même erreur en une seule exception :

```mermaid title="Comment une occurrence rejoint son exception"
flowchart TB
    span["Événement d'exception<br/>sur un span"] --> fp["Empreinte : service,<br/>type, message, pile"]
    log["Journal d'erreur avec<br/>une stack trace"] --> fp
    fp --> seen{"Déjà vue ?"}
    seen -->|"Non"| new["Nouvelle exception,<br/>non résolue"]
    seen -->|"Oui"| count["Comptée de nouveau ;<br/>rouverte si résolue"]
```

- **Une exception par service et par erreur.** L'empreinte est calculée à partir du service, du type d'exception, du message et de la stack trace. Les valeurs qui changent d'un appel à l'autre en sont d'abord retirées : UUID et autres identifiants, horodatages, adresses IP et e-mail, et nombres de sept chiffres ou plus. Ainsi `Order id=1042 not found` et `Order id=2077 not found` forment une seule exception. Une nouvelle exception est plutôt regroupée par son type et par les fonctions et fichiers de votre propre code dans sa stack trace : les numéros de ligne, les frames des bibliothèques et le message sont ignorés, si bien que les variantes levées par le même code sont une seule exception. Sans stack trace, c'est son message qui la regroupe, comme ci-dessus, dont on retire aussi les numéros de carte écrits par groupes, les numéros de sécurité sociale américains et les numéros de téléphone, internationaux compris : `Invalid SSN 123-45-6789 on file` et `Invalid SSN 987-65-4321 on file` sont donc une seule exception, tout comme `call +44 20 7946 0958 failed` et `call +49 30 123456 failed`. Les exceptions enregistrées avant ce regroupement gardent le leur.
- **Une nouvelle occurrence rouvre une exception résolue.** Si elle se reproduit après que vous l'avez résolue, le correctif n'a pas tenu, et l'exception est marquée **Régression**. Une occurrence antérieure à la résolution qui n'arrive dans OneUptime que plus tard ne la rouvre pas.
- **Une exception archivée reste archivée.** Ses nouvelles occurrences sont toujours comptées, mais elles ne déclenchent plus de notification.

> [!TIP]
> Pour tenir une erreur attendue à l'écart du suivi des exceptions, comme une saisie invalide que votre service a refusée, mettez l'attribut `error.class` à `user-error` ou `expected-denial` sur l'événement d'exception du span. OneUptime n'enregistre alors aucune exception pour elle.

## Avant de commencer

- **Des spans ou des journaux qui arrivent.** Instrumentez vos services avec [OpenTelemetry](/docs/telemetry/open-telemetry). L'onglet **Guide de configuration** montre le code pour votre langage.
- **Un rôle qui peut lire la télémétrie.** Propriétaire du projet, Administrateur du projet, Membre du projet, Lecteur, Administrateur de la télémétrie, Membre de la télémétrie ou Lecteur de la télémétrie, ou un rôle personnalisé avec la permission Read Exceptions. Résoudre et archiver demande Propriétaire du projet ou Administrateur du projet, ou la permission Edit Exceptions.

## Trier la liste

:::steps
### Ouvrir les exceptions

Ouvrez **Produits → Observabilité → Exceptions**. Le badge de l'onglet **Exceptions** compte les problèmes non résolus, et la liste s'ouvre sur les exceptions **Non résolu**.

### Choisir un statut

Passez de **Non résolu** à **Résolu**, **Archivé** et **Tous**. Le graphique au-dessus de la liste montre combien d'occurrences étaient **Non géré** et combien **Géré** au fil du temps. Une ligne marquée **Régression** est revenue après avoir été résolue, et une ligne marquée **Nouveau** a été vue pour la première fois au cours des dernières 24 heures.

Chaque ligne indique aussi combien d'utilisateurs l'exception a touchés sur la période choisie, avec un petit graphique de ses occurrences sur cette période. Une occurrence nomme son utilisateur avec l'attribut `user.id`, `enduser.id` ou `enduser.pseudo.id`, sur l'événement d'exception, son span ou son enregistrement de log, ou sa ressource ; les occurrences qui ne nomment aucun utilisateur ne sont pas comptées. Un ID utilisateur qu'une règle de nettoyage a masqué n'est jamais compté comme un utilisateur. Un ID haché compte tout de même une fois, comme utilisateur masqué ; les occurrences dont l'ID a été masqué en tout ou en partie comptent comme des événements avec un utilisateur masqué, car on ne peut pas les distinguer.

### Choisir ce qui compte comme un problème

**Problèmes**, la vue par défaut, masque les erreurs d'utilisateur et les refus attendus, pour que la liste montre ce qui demande un correctif. **Erreurs utilisateur** ne montre qu'eux, et **Tous** montre chaque exception.

### Chercher et filtrer

Tapez une requête comme `type:TypeError env:production`, voir [Syntaxe de recherche](/docs/telemetry/search-syntax#exceptions), ou cliquez sur une valeur de la barre latérale **Filtres** : un service, un hôte ou une autre ressource, un **Type d'exception**, un **Environnement** ou une **Classe d'erreur**. Cliquez plutôt sur le signe moins à côté d'une valeur pour exclure ces exceptions. **Attribuées à moi** n'affiche que les exceptions qui vous sont attribuées, et le menu de tri classe la liste par **Vu pour la dernière fois**, **Vu pour la première fois** ou **Le plus d'événements**.

**Vues enregistrées** garde la liste sous un nom, pour tout le projet : la recherche, les filtres, la plage de temps, le statut, ce qui compte comme un problème, **Attribuées à moi**, le tri et la taille de page. Une vue avec **Attribuées à moi** montre à chacun les exceptions qui lui sont attribuées, et **Effacer la vue** remet la liste comme elle s'ouvre au départ. L'adresse de la page nomme la vue choisie, donc un lien que vous partagez l'ouvre. Pour le reste, les vues enregistrées fonctionnent comme dans l'[Explorateur de journaux](/docs/telemetry/logs-explorer#enregistrer-une-vue).

### Ouvrir une exception

Cliquez sur une ligne pour ouvrir la page de l'exception.
:::

## La page d'une exception

Chaque page d'une exception s'ouvre sous le même en-tête : son type et son message, son statut, si elle a été gérée, sa classe d'erreur et son environnement, et ses informations clés : combien de fois elle s'est produite, quand elle a été vue la première et la dernière fois, son service et la personne à qui elle est attribuée. Sur chaque page sauf **Paramètres**, qui a ses propres boutons, **Résoudre** et **Archiver** figurent à côté, et le menu ⋯ qui les suit contient **Résoudre dans la prochaine version** et **Créer un moniteur**.

Le menu latéral de la page regroupe ce que vous faites d'une exception :

| Page | Ce qu'elle montre |
| --- | --- |
| **Vue d'ensemble** | **Où cela s'est produit** : la ligne de votre code d'où elle a été levée. Sa tendance dans le temps, et sa dernière occurrence : la version, l'environnement, l'empreinte, le span, la trace et la session utilisateur. En haut, l'explication de OneUptime AI sur ce qui s'est passé, quand l'IA est activée. |
| **Stack trace** | Les frames de la pile. Pour le code de navigateur, les fichiers et lignes d'origine, une fois que vous avez envoyé les [Source maps](/docs/telemetry/source-maps) de la version. |
| **Occurrences** | Chaque occurrence, avec son heure, son message et la trace où elle s'est produite. |
| **Contexte** | Les attributs de la dernière occurrence, son enregistrement de session s'il y en a un, et les étapes qui y ont mené. |
| **Journaux** | Les journaux écrits autour de la dernière occurrence. |
| **Corriger avec l'IA** | Une tâche IA qui corrige l'exception avec une pull request, et les autres, repliées en dessous. |
| **Paramètres** | Résoudre ou archiver l'exception. Elle se trouve sous **Gérer**, replié au départ. |
| **Journaux d'audit** | Qui a résolu, archivé, attribué ou fusionné l'exception, et quand. Elle se trouve aussi sous **Gérer**. |

**Où cela s'est produit** montre le premier frame de votre propre code, l'endroit le plus probable où l'erreur a été levée : son fichier et sa ligne d'origine une fois qu'une source map les a résolus, le code qui l'entoure quand la source map le contenait, et jusqu'à trois frames de votre code qui l'ont appelé. Sans frame dans votre propre code, la carte montre le frame le plus interne de la stack trace. **Voir toute la stack trace** ouvre tous les frames sur la page **Stack trace**. Quand la dernière occurrence n'a enregistré aucun frame structuré, la carte montre les premières lignes de la stack trace telles quelles (les dernières lignes d'un traceback Python, là où se trouve l'erreur), et une exception sans stack trace n'a pas de carte.

## Résoudre, rouvrir et archiver

Les boutons en haut de la page de l'exception et le menu ⋯ à côté d'eux, sa page **Paramètres** et le menu ⋯ de sa ligne dans la liste changent son statut :

| Action | Quand l'utiliser | Ce qui se passe ensuite |
| --- | --- | --- |
| **Résoudre** | Vous avez déployé le correctif. | Elle quitte la liste **Non résolu**. Une nouvelle occurrence la rouvre. |
| **Résoudre dans la prochaine version** | Le correctif sort dans votre prochaine version. | Elle quitte la liste **Non résolu**. Les occurrences de la version où elle a été vue en dernier ne la rouvrent pas, et une occurrence de toute autre version la rouvre. |
| **Rouvrir** | Le correctif n'a pas marché. | Elle est de nouveau non résolue. |
| **Archiver** | C'est du bruit que vous ne comptez pas corriger. | Elle quitte la liste. Les nouvelles occurrences sont comptées mais ne déclenchent plus de notification. |
| **Désarchiver** | Vous voulez de nouveau en entendre parler. | Elle revient dans la liste qui lui correspond. |

**Résoudre dans la prochaine version** se trouve dans le menu ⋯ en haut de la page de l'exception, dans le menu ⋯ de la ligne, sous **Actions groupées** et dans **Paramètres**, tant que les occurrences de l'exception nomment leur version : l'attribut de ressource `service.version`.

**Paramètres** indique qui a résolu ou archivé l'exception en dernier, et quand. Ses boutons s'intitulent **Marquer comme résolu** ou **Marquer comme non résolu**, et **Archiver** ou **Désarchiver**.

Pour en changer plusieurs à la fois, cochez leurs lignes dans la liste, ou la case au-dessus des lignes pour toutes les exceptions de la page, et utilisez les mêmes actions sous **Actions groupées**. Une fois toutes les exceptions de la page cochées, la barre au-dessus des lignes propose de sélectionner toutes les exceptions qui correspondent à la recherche et aux filtres de la liste, sur toutes les pages, jusqu'à 10 000 à la fois ; une action demande alors confirmation avant de les modifier. Le résultat indique quelles exceptions ont été modifiées, lesquelles sont restées telles quelles, et pourquoi.

**Attribuer**, sous **Responsable** dans l'en-tête de l'exception, la confie à une personne ou à une équipe ; cliquez sur son nom pour la confier à quelqu'un d'autre, et sur le × à côté pour annuler l'attribution. Chaque ligne montre à qui elle appartient, son menu ⋯ propose **M'attribuer**, et **Attribuer à…** sous **Actions groupées** en attribue plusieurs à la fois. La personne à qui elle est attribuée, ou chaque membre de l'équipe, reçoit une notification selon la ligne **Exception qui m'est attribuée** de ses [Paramètres de notification](/docs/notifications/notification-settings) ; la personne qui l'a attribuée n'en reçoit pas.

**Créer un moniteur**, dans le menu ⋯ en haut de la page de l'exception, ouvre un nouveau [moniteur d'exceptions](/docs/monitor/exceptions-monitor) pour le type de cette exception dans son service, afin de vous alerter quand elle se reproduit. Il est proposé à ceux qui peuvent créer des moniteurs.

**Activité**, en bas de la **Vue d'ensemble** de l'exception, indique qui l'a modifiée et quand, les plus récentes en premier : qui l'a résolue, rouverte, archivée ou attribuée, a fusionné une autre exception avec elle ou en a défusionné une, et quand elle est revenue après avoir été résolue. Chaque modification y figure, faite sur la page de l'exception, dans la liste, sous **Actions groupées**, par l'API ou par OneUptime lui-même, et une modification faite avec une clé API porte le nom de la clé.

## Classes d'erreur

Chaque exception a une classe d'erreur, qui dit à qui revient le problème. OneUptime AI la définit quand il trie un insight sur l'exception, comme une exception nouvelle ou en forte hausse : voir [AI SRE](/docs/ai/ai-sre#analyses-détection-proactive). Une exception qu'il n'a pas triée reste `unknown`.

| Classe | Ce qu'elle signifie | Dans **Problèmes** |
| --- | --- | --- |
| `code-fault` | Un défaut dans le code. La seule classe que l'IA corrige d'elle-même. | Oui |
| `infrastructure` | Un délai dépassé, une connexion coupée ou des ressources épuisées. | Oui |
| `unknown` | Pas encore classée. | Oui |
| `user-error` | La conséquence d'une saisie invalide d'un utilisateur. | Non |
| `expected-denial` | Un contrôle qui fait son travail, comme une connexion refusée. | Non |

Avec **Archiver les exceptions attendues** activé, dans les paramètres des insights IA, les exceptions que le tri identifie comme des refus attendus sont archivées pour vous.

## L'expliquer avec l'IA

En haut de la **Vue d'ensemble** d'une exception, **Expliquer avec OneUptime AI** demande à OneUptime AI ce qui n'a pas fonctionné. Il lit la stack trace, la trace et les journaux de la dernière occurrence, ainsi que les déploiements du service autour du moment où l'exception a commencé, et répond dans la carte **Ce qui s'est passé** :

| Partie | Ce qu'elle dit |
| --- | --- |
| **Ce qui s'est passé** | Une ou deux phrases, le degré de certitude de OneUptime AI, et l'endroit où se trouve la faute : le code, une dépendance, l'infrastructure, une entrée invalide ou la configuration. |
| **Cause racine probable** | La cause, et le frame, le span, la ligne de journal ou le déploiement qui la montre. |
| **Correctif suggéré** | Ce qu'il faut changer. |
| **Où regarder** | Les frames de la stack trace à ouvrir en premier. |
| **Prochaines étapes** | Au plus trois étapes pour la confirmer ou la corriger. |

L'explication est conservée sur l'exception : la personne suivante qui l'ouvre la lit tout de suite, et **Expliquer à nouveau** en demande une nouvelle. **Corriger avec l'IA** ouvre la page **Corriger avec l'IA** de l'exception, et **Poser une question complémentaire** ouvre Ask AI sur l'exception.

Les identifiants, les adresses e-mail et IP et les jetons sont retirés de tout ce qui est envoyé, et seuls quelques attributs d'un span sont envoyés, comme sa route et son code de statut. L'explication utilise le fournisseur LLM et les crédits IA du projet, et n'est pas proposée tant que **Activer l'IA** est désactivé. Toute personne qui peut lire l'exception peut en demander une.

Sous les cartes, **Exceptions similaires** liste jusqu'à cinq autres exceptions qui ressemblent à celle-ci : le **Même message** une fois les valeurs retirées, le **Même emplacement dans le code** de votre code, ou un **Message similaire** avec la plupart des mêmes mots. Une même cause peut se retrouver dans plusieurs exceptions, donc **Vérifier avec OneUptime AI** dit de chacune si c'est **Probablement le même bug**, **Un bug lié** ou **Un autre bug**, et pourquoi. La vérification utilise les crédits d'IA du projet et n'est pas proposée tant que **Activer l'IA** est désactivé. Sa réponse est conservée jusqu'à la prochaine occurrence.

Fusionnez avec cette exception celle que OneUptime AI juge **Probablement le même bug**, dans le même service, avec **Fusionner** à côté : ses occurrences, passées et à venir, comptent dès lors sur cette exception et apparaissent sur sa page, et elle quitte la liste. **Fusionnées avec cette exception** en dessous liste ce qui a été fusionné, et **Défusionner** à côté de chacune, ou sur la page d'une exception fusionnée, lui rend sa propre place dans la liste, avec ses occurrences depuis. Fusionner et défusionner demandent la permission de modifier les exceptions. Qui a fusionné une exception, et qui l'a défusionnée, figure sur sa page **Journaux d'audit** ; l'exception avec laquelle elle a été fusionnée n'a pas d'entrée, car rien de ce que quelqu'un y avait réglé n'a changé.

## La corriger avec l'IA

La page **Corriger avec l'IA** commence par une seule tâche, lancée avec **Corriger avec l'IA**. Elle s'exécute comme une tâche IA qui ouvre une pull request dans votre dépôt de code, et ce que fait la pull request dépend de la [classe d'erreur](#classes-derreur) de l'exception :

| Classe d'erreur | Ce que fait la pull request |
| --- | --- |
| `user-error` ou `expected-denial` | Gère mieux l'erreur, sans changer ce que fait le code : vérifie la saisie plus tôt avec un message clair, garde les données utilisateur hors du message et marque l'erreur comme gérée. |
| Toute autre classe, ou pas encore classée | Trouve la cause racine dans votre code et la corrige. |

Trois étapes en dessous expliquent son fonctionnement : la tâche lit la stack trace et trouve le code qui a levé l'exception, modifie ce code dans votre dépôt sur une branche à elle, et ouvre une pull request que vous relisez. Rien ne change tant que vous ne l'avez pas fusionnée. Une fois qu'elle a tourné, son bouton devient **Corriger à nouveau**, ou **Réessayer** quand la tentative a échoué ou n'a trouvé aucun correctif.

Dans la section **Autres tâches d'IA**, repliée en dessous, **Lancer** ouvre les autres pull requests :

| Tâche | Ce que fait la pull request |
| --- | --- |
| **Corriger le code** | Corrige la cause racine. Proposée quand **Corriger avec l'IA** gère une erreur attendue. |
| **Mieux gérer l'erreur** | Gère mieux une erreur attendue, comme ci-dessus. Proposée quand **Corriger avec l'IA** corrige le code. |
| **Écrire un test de régression** | Ajoute un test qui reproduit l'exception et échoue tant que le bug n'est pas corrigé. Elle ne corrige pas le bug. |

L'IA a d'abord besoin de trois choses : un fournisseur LLM, un dépôt connecté (sur GitHub, GitLab, Forgejo ou Gitea, ou tout serveur Git), et un agent IA en ligne pour exécuter la tâche. La page vérifie chacune et renvoie vers ce qui manque. Les tâches sont en pause tant que l'exception est résolue ou archivée. Voir [Code](/docs/ai/ai-agent). Démarrer une tâche demande l'autorisation de modifier le dépôt où elle travaille : qui ne peut que lire l'exception voit ses tâches, mais ne peut pas en démarrer.

## Trouver et corriger les exceptions nouvelles ou en hausse avec l'IA

Toutes les 15 minutes, OneUptime parcourt vos exceptions à la recherche des nouvelles, de celles qui se produisent soudain bien plus souvent et des services dont les exceptions n'ont aucune stack trace, et enregistre ce qu'il trouve comme analyses IA, avec les preuves. OneUptime AI examine ensuite chacune de celles qui durent et ouvre une pull request pour celles qu'il peut corriger lorsque la correction est activée. Rien n'est jamais fusionné : votre équipe relit chaque pull request.

| Constat | Quand OneUptime l'enregistre | La pull request |
| --- | --- | --- |
| **Nouvelle exception** | Une exception vue pour la première fois au cours des dernières 48 heures, qui s'est produite 3 fois ou plus et se produit encore. Pendant les 24 premières heures d'un service, quand personne ne peut encore dire lesquelles de ses erreurs sont nouvelles, seulement à partir de 50 fois. Une exception qui revient après que OneUptime a clos son constat en reçoit un nouveau. | Corrige l'exception, ou la gère mieux. |
| **Pic d'exceptions** | Une exception vue pour la première fois il y a plus de 48 heures et qui s'est produite 10 fois ou plus au cours de la dernière heure, à 5 fois ou plus son rythme horaire des 24 heures précédentes. | Corrige l'exception, ou la gère mieux. |
| **Stack trace manquante** | Les exceptions qu'un service a enregistrées le dernier jour n'ont aucune stack trace et se sont produites, ensemble, 20 fois ou plus. | Fait enregistrer au service une stack trace avec chaque exception. |

La pull request d'une exception nouvelle ou en hausse est la tâche IA propre à l'exception, celle que lance sa page **Corriger avec l'IA**, et elle attend qu'OneUptime AI ait examiné le constat. S'il trouve le code en cause (`code-fault`), la pull request le corrige, comme le fait **Corriger le code**. S'il trouve une erreur attendue (`user-error` ou `expected-denial`), la pull request gère mieux l'erreur, comme le fait **Mieux gérer l'erreur**. Tout autre verdict n'ouvre aucune pull request de lui-même. Avec **Archiver les exceptions attendues** activé, un refus attendu est archivé à la place et n'obtient aucune pull request.

OneUptime AI n'en ouvre une de lui-même que pour une exception levée dans votre propre code : une exception dont la stack trace contient un frame de votre code, et pas seulement des frames de bibliothèques ou de l'environnement d'exécution. Une pull request que quelqu'un a fermée sans la fusionner met en pause les pull requests automatiques pour cette exception. Chacun peut toujours demander n'importe laquelle d'entre elles avec **Corriger avec l'IA** sur le constat.

### L'activer

**Exceptions → IA → Paramètres** contient deux interrupteurs : **Trouver les exceptions nouvelles ou en hausse**, activé par défaut pour chaque projet (en lecture seule ; ne modifie aucun code), et **Corriger les exceptions nouvelles ou en hausse avec des pull requests**, désactivé jusqu'à ce que vous l'activiez. Tant que **Trouver les exceptions nouvelles ou en hausse** est désactivé, les exceptions nouvelles ou en hausse restent l'affaire des analyses IA, comme avant : voir [AI SRE](/docs/ai/ai-sre#analyses-détection-proactive). Avec **Activer l'IA** désactivé, elles sont toujours trouvées, mais OneUptime AI n'en fait rien. Pour ouvrir des pull requests, OneUptime AI a besoin d'un dépôt connecté dans [Code](/docs/ai/ai-agent) : la page indique d'abord ce qui manque. Le code de chaque dépôt est modifié sur le Runner que le dépôt choisit dans Code.

OneUptime AI ouvre de lui-même au plus 5 pull requests par jour (UTC), pour toute la télémétrie qu'il corrige, une par constat, et jamais plus que la limite de pull requests IA ouvertes d'un dépôt.

### Règles IA

Sans règle, OneUptime AI examine chaque exception qu'il trouve et ouvre une pull request pour chacune de celles qu'il peut corriger tant que la correction est activée. Les **Règles IA** sous **Plus de paramètres** restreignent cela, en trois étapes :

| Étape | Ce qu'elle décide |
| --- | --- |
| **Correspondance** | Quels services : ceux choisis, ceux qui portent certaines étiquettes, ou ceux dont le nom correspond à un motif. |
| **Investiguer** | **Immédiatement**, ou **Seulement s'il est encore trouvé après une attente** : une exception qui disparaît pendant l'attente n'est pas examinée. |
| **Correction** | **Ne pas corriger**, **Demander avant de corriger** ou **Corriger sans demander**. Demander d'abord laisse la pull request à une personne : le constat propose **Corriger avec l'IA**. |

Sous **Plus de champs**, une règle choisit les dépôts de code, les serveurs MCP et le fournisseur de LLM qu'OneUptime AI peut utiliser pour elle. Si rien n'est choisi, il peut tous les utiliser, ainsi que le fournisseur de LLM par défaut du projet. Son **Contexte IA** contient [des notes sur ce qu'elle cible](/docs/ai/ai-context#les-notes-propres-à-une-règle-ia), qu'OneUptime AI lit après celles du projet.

### Voir ce qu'il a fait

- **Exceptions → IA → Analyses** liste ce qu'OneUptime a trouvé, chaque constat avec ses preuves, dont les frames de votre code dans sa stack trace. **View Exception Group** ouvre l'exception, et pour les stack traces manquantes d'un service, **Ouvrir dans Exceptions** ouvre ses exceptions non résolues du dernier jour.
- **Exceptions → IA → Activité** liste chaque investigation et chaque pull request, de la plus récente à la plus ancienne, avec l'état de chacune et ce que chaque investigation a trouvé. Une pull request dit où en est sa tâche dans Code : un correctif redemandé avec Réessayer après un échec n'apparaît plus comme en échec, avec la pull request qu'il a ouverte.
- La pull request explique pourquoi elle a été ouverte, avec un lien vers son constat. Celle d'une exception nouvelle ou en hausse renvoie aussi vers l'exception et apparaît sur sa page **Corriger avec l'IA**. Dans Code, sa tâche nomme l'exception qu'elle corrige, ou le constat d'où elle vient.

## Analyses des exceptions

L'onglet **Analyses** compte vos exceptions **Non résolu**, **Résolu** et **Archivé** ainsi que votre taux de résolution, et liste les exceptions les plus fréquentes, les services qu'elles touchent et les plus récemment vues.

**Quoi de neuf**, en haut de l'onglet, demande à OneUptime AI, avec **Résumer avec OneUptime AI**, de résumer les exceptions vues pour la première fois dans les dernières 24 heures et celles revenues après avoir été résolues : quelques phrases sur l'ensemble, puis chacune en une ligne, la plus urgente d'abord, avec un lien vers l'exception. Le résumé est écrit quand vous le demandez et conservé jusqu'à la prochaine occurrence, donc le redemander ne coûte rien ; il utilise les crédits d'IA du projet et n'est pas proposé tant que **Activer l'IA** est désactivé.

## Dépannage

:::details Une exception que je viens de lever n'est pas dans la liste
Vérifiez d'abord la vue : **Problèmes** masque les erreurs d'utilisateur et les refus attendus, choisissez donc **Tous**. Élargissez ensuite la plage de temps, et vérifiez que l'exception a bien été enregistrée sur un span, ou dans un journal avec une stack trace.
:::

:::details Une erreur apparaît comme plusieurs exceptions
L'empreinte inclut le message et la stack trace. Quand ils diffèrent, par exemple quand un message contient un petit nombre ou un nom qui change à chaque appel, chaque variante est sa propre exception. Les nouvelles exceptions sont plutôt regroupées par les fonctions de votre propre code, ou par un message sans ses numéros de carte, de sécurité sociale et de téléphone, cela concerne donc surtout les exceptions enregistrées avant ; fusionnez-en deux qui sont le même bug depuis **Exceptions similaires**. Une règle de masquage ne scinde pas une exception : elle est regroupée selon ce qu'elle disait avant les règles. Une exception trouvée dans des journaux qu'une règle a scindée en deux dans une version antérieure de OneUptime reste scindée. Dès qu'une nouvelle occurrence arrive, les deux sont marquées **Séparée** dans la liste des exceptions, et la page de chacune nomme l'autre : **Fusionner les exceptions** les y réunit en une seule, sans OneUptime AI. La plus ancienne des deux est conservée, et **Défusionner** annule l'opération.

Pour ne lister que ces paires, activez **Séparées par une règle de masquage** à côté du bouton **Attribuées à moi** : chaque paire apparaît alors une seule fois, par l'exception que la règle a séparée, et le graphique et les nombres de la barre latérale ne comptent plus que ces exceptions. Le bouton apparaît tant que le projet a une paire à fusionner, avec le nombre de celles que la liste contient dans son statut, sa plage de temps et ses filtres, et les vues enregistrées et les liens le conservent.

Quand OneUptime ne peut pas lire à quelle exception appartient une occurrence, il réessaie et compte l'occurrence dès qu'il le peut : il ne crée jamais une seconde exception pour une erreur qu'il connaît déjà. Une exception qu'une version antérieure de OneUptime a ainsi créée deux fois, la seconde alertant comme une nouvelle exception, est de nouveau fusionnée avec la première à sa prochaine occurrence, ou après une mise à niveau si son erreur ne se reproduit jamais : la plus ancienne est conservée, rien ne déclenche d'alerte, et **Défusionner** annule l'opération. Une paire dont OneUptime ne peut pas prouver qu'elle est une seule erreur, comme une paire dont une règle de masquage a modifié le texte, reste en deux : fusionnez-les depuis **Exceptions similaires**.
:::

:::details L'empreinte d'une exception a changé
Quand une règle de masquage cache une partie de ce dont l'empreinte d'une exception a été calculée, comme un numéro de carte dans son message, quiconque lit l'exception pourrait hacher des suppositions sur la valeur masquée et les comparer à l'empreinte. Aussi, à sa prochaine occurrence que la règle modifie, OneUptime passe l'exception à une empreinte calculée avec une clé de votre projet. Elle reste la même exception, avec son statut, son assignation, son historique et ses compteurs. Les occurrences enregistrées avant gardent l'ancienne empreinte jusqu'à la fin de leur conservation, et la page de l'exception les affiche toujours ; ensuite, l'ancienne empreinte est supprimée. Une valeur que OneUptime retire avant de calculer l'empreinte, comme une adresse e-mail, ne change rien. Une exception d'un programme Java qu'une version antérieure de OneUptime regroupait par une classe que la JVM crée pendant son exécution, comme `$Proxy45`, est déplacée de la même façon à sa prochaine occurrence : ces noms changent à chaque redémarrage et ne comptent donc plus.
:::

:::details Une exception résolue revient sans cesse
Une nouvelle occurrence rouvre volontairement une exception résolue : l'erreur se produit encore. Vérifiez que le correctif a atteint la version qui la signale, ou archivez l'exception si vous ne voulez plus en entendre parler. Si d'anciens pods de la version continuent de la signaler pendant un déploiement, utilisez plutôt **Résoudre dans la prochaine version**.
:::

## Étapes suivantes

:::cards
- [Surveillance des exceptions](/docs/monitor/exceptions-monitor): Être alerté quand les exceptions s'envolent.
- [Source maps](/docs/telemetry/source-maps): Des stack traces lisibles pour le code de navigateur.
- [Code](/docs/ai/ai-agent): Comment l'IA corrige du code et ouvre des pull requests.
- [Explorateur de traces](/docs/telemetry/traces-explorer): Voir la requête où une exception s'est produite.
:::
