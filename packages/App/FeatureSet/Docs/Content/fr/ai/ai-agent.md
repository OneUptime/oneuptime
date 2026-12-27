# Code

Code est l'endroit où vous demandez à OneUptime AI de travailler dans vos dépôts, comme vous le demanderiez à un agent de code : corriger un bug, écrire des tests, expliquer le code, faire une modification. Code s'ouvre sur la zone où vous demandez, avec le dépôt et la branche choisis dedans et toutes les tâches en dessous ; la page d'une tâche est une conversation à laquelle vous pouvez répondre. OneUptime lance aussi des tâches de lui-même, à partir d'exceptions, de traces et d'investigations. Un [Runner](/docs/runbooks/agents) clone le dépôt, écrit la modification sur une nouvelle branche, la compile et la teste, puis ouvre une pull request. Une personne relit et fusionne chacune d'elles : le Runner peut pousser des branches et ouvrir des pull requests, rien de plus.

:::cards
- [Demander à l'IA dans un dépôt](#demander-à-lia-dans-un-dépôt): Une demande avec vos propres mots, et le contexte dont elle a besoin.
- [La conversation d'une tâche](#la-conversation-dune-tâche): Ce que l'IA a fait, ce qu'elle a modifié, et votre réponse.
- [Déroulement d'une exécution de correction](#déroulement-dune-exécution-de-correction): D'un clic à une pull request, étape par étape.
- [Où démarrent les tâches de correction](#où-démarrent-les-tâches-de-correction): Les tâches que OneUptime lance, et ce que fait chaque pull request.
- [Télémétrie de production dans une correction](#télémétrie-de-production-dans-une-correction): Ce qu'une correction lit de la production pendant qu'elle écrit la modification.
- [Revue de production des pull requests](#revue-de-production-des-pull-requests): Ce que la production dit du code que modifie chaque pull request.
- [Connecter un dépôt](#connecter-un-dépôt): GitHub, GitLab, Forgejo ou Gitea, ou tout serveur Git.
- [Avant de commencer](#avant-de-commencer): Un modèle, un dépôt connecté et un Runner.
- [Quand une correction échoue](#quand-une-correction-échoue): Ce qui arrive à une exécution qui échoue, se bloque ou attend.
:::

> [!TIP]
> Vous pouvez aussi lancer cela depuis GitHub. Mentionnez la GitHub App de OneUptime dans une issue ou une pull request, et elle implémente, révise ou relit sur place : voir [GitHub App](/docs/ai/github-app). C'est le même agent, le même Runner et les mêmes limites ; seul le déclencheur change.

## Demander à l'IA dans un dépôt

:::steps
### Ouvrir Code

Ouvrez **Produits → Code**. Code s'ouvre sur **Que doit faire l'IA ?** : la zone où vous demandez, avec toutes les tâches en dessous, les plus récentes d'abord ; filtrez-les selon où elles en sont, chaque filtre avec son nombre, ou cherchez-les par titre ou par numéro. S'il n'y a encore aucun dépôt, Code propose plutôt **Connecter GitHub**, avec GitLab, Forgejo ou Gitea et tout serveur Git en dessous (voir [Connecter un dépôt](#connecter-un-dépôt)). **Dépôts**, dans son menu latéral, liste les dépôts où l'IA peut travailler, et regroupe sous **Non connecté** ceux que OneUptime n'atteint plus. La page de chaque dépôt a la même zone pour ce dépôt. Sur les deux pages, vous pouvez cocher les tâches en échec ou arrêtées, dans les dépôts où vous pouvez demander à l'IA, et les réessayer toutes avec **Réessayer la sélection** ; une tâche qui ne peut pas être réessayée dit pourquoi.

### Choisir le dépôt et la branche

La zone s'ouvre sur le dépôt que vous avez choisi en dernier. Choisissez-en un autre dans sa rangée du bas et, à côté, la branche d'où part la tâche : la branche principale du dépôt, marquée **Par défaut**, jusqu'à ce que vous en choisissiez une autre. L'IA crée sa branche à partir de celle que vous choisissez et ouvre sa pull request vers elle.

### Dire ce que vous voulez

Écrivez la modification, le bug ou la question avec vos propres mots. Tant que rien n'a été demandé, Code en suggère quelques-unes sous **Essayez de demander**.

### Ajouter du contexte

Cliquez sur **Ajouter du contexte** pour donner à l'IA ce dont elle a besoin : un fichier ou un dossier du dépôt, une note, un lien ou un enregistrement du projet. OneUptime lit chaque enregistrement au moment où vous envoyez la demande, avec vos permissions, et conserve ce que l'IA a reçu.

### Lancer la tâche

Cliquez sur **Lancer la tâche**, ou appuyez sur Entrée. La page de la tâche s'ouvre, et le travail de l'IA s'y affiche au fur et à mesure.
:::

| Contexte | Ce que reçoit l'IA |
| --- | --- |
| **Fichier ou dossier** | Un chemin dans le dépôt, que l'IA lit en premier. |
| **Note** | Un texte que vous collez : une erreur, une spécification, une ligne de log. |
| **Lien** | Une adresse web, comme référence. |
| **Incident** ou **Alerte** | Son état, sa description et sa cause racine, tels qu'ils sont quand vous envoyez la demande. |
| **Exception** | Son message et sa stack trace. |
| **Moniteur** | Son type, son statut et sa description. |
| **Trace** | Ses spans : leurs noms, leurs durées et leurs erreurs. |
| **Journaux** | Les 20 dernières lignes de log qui contiennent votre recherche, sur la dernière heure, le dernier jour ou la dernière semaine. |
| **Profil de performance** | Où va le temps d'une fonction dans les profils de son service : qui l'appelle, ce qu'elle appelle et ses lignes les plus chaudes. |

Une demande porte au plus 10 éléments de contexte. Les jetons, clés, mots de passe, adresses e-mail, numéros de téléphone et numéros de sécurité sociale présents dans ce que OneUptime lit sont masqués avant que l'IA ne les voie, comme partout où OneUptime AI lit vos données.

## La conversation d'une tâche

La page d'une tâche est une conversation : ce qui a été demandé et le contexte ajouté, puis le tour de l'IA – ses étapes, affichées au fur et à mesure (les fichiers qu'elle a lus et modifiés, ce qu'elle a cherché, les commandes qu'elle a exécutées), sa réponse, les fichiers qu'elle a modifiés avec leur diff, et la pull request. Le haut de la page indique où travaille la tâche (son dépôt et la branche d'où elle est partie), combien de fichiers et de lignes elle a modifiés, combien de temps l'IA y a travaillé, avec un bouton vers sa pull request, et où en est la tâche :

| État | Ce que cela signifie |
| --- | --- |
| **En file d'attente** | Elle attend qu'un Runner la prenne. |
| **Nouvelle tentative** | Un tour que l'IA réessaie d'elle-même indique quelle tentative vient ensuite et quand ; **Réessayer maintenant** la lance tout de suite. |
| **En cours…** | L'IA y travaille. **Arrêter** l'arrête ; ce qu'elle a poussé reste sur la branche. |
| **En attente de votre part** | L'IA a posé une question. Répondez-y dans la zone en dessous. |
| **Terminé** | L'IA a fini : sa réponse, et la pull request si elle a modifié du code. |
| **Échec** | Le tour n'a pas pu aboutir, et dit pourquoi, et après combien de tentatives quand l'IA l'a réessayé d'elle-même. **Réessayer** redemande la même chose. Une correction lancée par OneUptime est redemandée avec ce dont elle est partie, sauf si elle a peut-être déjà poussé une branche ou ouvert une pull request : le tour le dit alors à la place. |
| **Arrêté** | Quelqu'un l'a arrêtée. **Réessayer** redemande la même chose. |

Pour donner suite, écrivez dans la zone en bas, qui reste visible pendant que la conversation défile : répondez à l'IA, ajoutez du contexte ou demandez des modifications. Chaque réponse est le tour suivant de la même tâche : elle travaille sur la même branche et pousse vers la même pull request tant que celle-ci est ouverte. Une tâche ne fait qu'un tour à la fois, donc la zone attend pendant que l'IA travaille. Le **Journal** de chaque tour est le relevé exact de ce qu'il a fait. Sur une tâche de plus d'un tour, un sélecteur en haut de la page **Journal** passe d'un tour à l'autre. Une tâche de plus de 200 tours affiche son premier tour et ses 199 plus récents, avec entre eux une ligne qui indique combien de tours précédents ne sont pas affichés. Le haut de la page compte toujours chaque tour. **Afficher les tours précédents**, sous cette ligne, affiche les 50 tours avant ceux qui sont affichés, à chaque fois que vous appuyez dessus, et le sélecteur de la page **Journal** les liste aussi. Une tâche s'ouvre en haut ; tant que son tour le plus récent n'est pas visible, **Aller au plus récent** au-dessus de la zone vous y emmène.

Toute personne qui peut lire un dépôt lit ses tâches. Demander à l'IA, répondre et arrêter une tâche demandent la permission de modifier le dépôt, tout comme voir le diff d'une modification : les autres voient quels fichiers ont changé. Les tâches que OneUptime lance de lui-même (ci-dessous) figurent aussi dans leur dépôt, comme des conversations auxquelles vous pouvez répondre.

Une tâche au sujet d'un incident ou d'une alerte privés, lancée depuis son investigation ou depuis l'une de ses corrections, n'est lue, avec ses réponses et sa pull request, que par ceux qui peuvent lire l'enregistrement et, une fois l'enregistrement supprimé, uniquement par les Propriétaires du projet et les Administrateurs du projet. Une tâche au sujet d'une exception, d'une analyse d'AI Insights, ou des journaux, des traces ou des performances d'un service est lue par ceux qui peuvent lire le service ou l'autre ressource dont il s'agit et, une fois l'exception ou l'analyse supprimée, uniquement par les Propriétaires du projet et les Administrateurs du projet. Il en va de même pour une tâche dont la demande ou les réponses portent une exception, un moniteur, ou les journaux ou un profil de performance d'un service. Ce que OneUptime AI fait ensuite sur la pull request de l'une de ces tâches, comme une relecture ou une révision, est lu par les mêmes personnes. Pour tous les autres, les listes, filtres, recherches et décomptes du dépôt la laissent de côté. Voir [Incidents, alertes et épisodes privés](/docs/permissions/index#incidents-alertes-et-épisodes-privés).

Il en va de même d'une tâche qui contient un incident ou une alerte privés : une tâche demandée avec lui comme contexte, une tâche à laquelle une réponse l'a ajouté et la tâche d'une action à mener d'un postmortem. Une tâche qui en contient plusieurs n'est lue que par ceux qui peuvent tous les lire. La boîte de dialogue qui ajoute un incident ou une alerte à une requête le dit.

## Déroulement d'une exécution de correction

```mermaid title="D'un clic à une pull request"
flowchart TB
    S["Une demande, un<br/>bouton ou un<br/>déclencheur"] --> Q["Une tâche de<br/>correction est<br/>mise en file"]
    Q --> R["Le Runner du dépôt<br/>la prend"]
    R --> C["Il clone le dépôt<br/>et crée une branche"]
    C --> A["L'agent de code<br/>écrit la modification"]
    A -->|"sur votre propre Runner"| V["Il compile et teste<br/>la modification comme<br/>le dit AGENTS.md"]
    V -->|"un échec"| A
    V --> P["Commit, push et<br/>ouverture d'une<br/>pull request"]
    A -->|"sur le Runner global"| P
    P --> H["Une personne la relit<br/>et la fusionne"]
```

1. Vous cliquez sur **Lancer la tâche** dans Code, ou sur **Corriger avec l'IA** sur une exception non résolue, ou un autre bouton ou déclencheur lance une tâche (voir [Où démarrent les tâches de correction](#où-démarrent-les-tâches-de-correction)).
2. La tâche est mise en file sur son dépôt, et le Runner sur lequel le dépôt travaille la prend : celui qu'il choisit, sinon le Runner par défaut du projet, sinon un Runner global (voir [Choisir le Runner du dépôt](#choisir-le-runner-du-dépôt)).
3. Le Runner récupère le contexte de la tâche. Pour une demande, ce sont ses mots, le contexte ajouté et la conversation jusque-là ; pour une exception, son type, son message et sa stack trace.
4. Il clone le dépôt dans un espace de travail qui lui est propre et crée une branche. Une correction d'exception s'appelle `oneuptime-fix-exception-` suivi des premiers caractères de l'identifiant de l'exécution. Une demande part de la branche choisie quand elle a été faite, et sa pull request s'ouvre vers celle-ci. Une réponse travaille plutôt sur la branche de la pull request ouverte de la tâche.
5. Un agent de code, propulsé par le fournisseur LLM de votre projet, lit le code et écrit la modification. Le serveur OneUptime effectue les appels au LLM, si bien que le Runner ne détient jamais la clé d'API de votre fournisseur, et chaque appel est mesuré et listé dans les journaux IA. Une correction d'exception, de trace lente ou d'incident consulte aussi les données de production pendant qu'elle travaille : les exceptions, les traces, les logs et les métriques des services du dépôt (voir [Télémétrie de production dans une correction](#télémétrie-de-production-dans-une-correction)).
6. Sur votre propre Runner, l'agent de code compile et teste sa modification comme le dit le `AGENTS.md` du dépôt avant que quoi que ce soit ne soit commité, et répare ce qui échoue (voir [Vérification avant la pull request](#vérification-avant-la-pull-request)).
7. Le Runner committe, pousse la branche, ouvre la pull request (pour une demande, seulement si elle a modifié du code) et supprime l'espace de travail.

La page d'où la tâche a été lancée affiche son état en direct. Chaque tâche est listée dans son dépôt sous **Produits → Code** : sa page est sa conversation, et le **Journal** de chaque tour a une ligne pour chaque appel au LLM, pour chaque fichier que le Runner a lu ou écrit et pour chaque commande qu'il a exécutée.

Une exécution fait autant d'appels au LLM et de requêtes sur la télémétrie de production que son travail l'exige, dans sa limite de temps : 120 minutes, sauf si le projet fixe la sienne. Le projet peut limiter davantage chaque exécution dans **Limites par exécution**, sous **Plus de paramètres** dans **Paramètres du projet → IA → Fonctionnalités IA** ; une exécution qui atteint une limite se termine par un résumé du travail accompli. Un Runner antérieur à cette version arrête toujours une exécution à 40 appels au LLM et 100 000 jetons de sortie : mettez-le à jour pour les lever. Les exécutions de correction comptent aussi dans les limites quotidiennes d'IA du projet, lorsque le projet les fixe.

## Où démarrent les tâches de correction

| Où | Clic | La pull request |
| --- | --- | --- |
| La page **Corriger avec l'IA** d'une exception | **Corriger avec l'IA** | Corrige le bug à l'origine de l'exception. Pour une erreur attendue, comme une saisie invalide, elle améliore plutôt la gestion de l'erreur : retire les données utilisateur du message, valide la saisie plus tôt et marque l'erreur comme gérée, sans changer le comportement. |
| **Autres tâches d'IA** sur la page **Corriger avec l'IA** d'une exception | **Lancer** sur **Écrire un test de régression** | Ajoute un test qui reproduit l'exception et échoue jusqu'à ce que le bug soit corrigé. |
| **Autres tâches d'IA** sur la page **Corriger avec l'IA** d'une exception | **Lancer** sur **Corriger le code** ou **Mieux gérer l'erreur** | Le type de correctif que **Corriger avec l'IA** n'apporte pas à l'exception. |
| L'étape **Remédiation** de la carte **OneUptime AI** d'un incident ou d'une alerte | **Ouvrir une pull request de correction** | Corrige la cause racine publiée par l'investigation (voir [Corrections de code automatiques à partir des investigations](#corrections-de-code-automatiques-à-partir-des-investigations)). |
| Une trace qui vaut d'être corrigée | **Accélérer avec l'IA** | Corrige le schéma lent que le bouton indique, comme une requête N+1 ou des appels qui pourraient s'exécuter en parallèle. |
| La page **Journaux** d'un service | **Améliorer la journalisation** | Rend les logs du service structurés, au bon niveau de gravité et reliés à ses traces, sans changer le comportement. |
| La page **Traces** d'un service | **Améliorer le traçage** | Ajoute des spans et des attributs là où le tracing du service manque, sans changer le comportement. |
| Une fonction dans **Profils** | **Corriger avec l'IA** | Fait faire à la fonction le même travail avec moins de temps ou de mémoire, avec son profil comme preuve. |

Ces boutons n'apparaissent que là où ils peuvent lancer une tâche. Quand l'IA est désactivée pour le projet, aucun n'apparaît et le menu latéral d'une exception ne propose pas **Corriger avec l'IA**. **Améliorer la journalisation** et **Améliorer le traçage** apparaissent dès qu'un dépôt est connecté et que rien n'empêche l'IA d'y travailler (comme le forfait, des crédits IA épuisés ou aucun Runner en ligne), et **Accélérer avec l'IA** seulement sur une trace qui vaut d'être corrigée (voir [Explorateur de traces](/docs/telemetry/traces-explorer)). Le bouton **Corriger avec l'IA** d'une fonction n'apparaît que sur le propre code de l'application qui prend au moins 5 % du temps ou de la mémoire du profil, ou dont la part a augmenté de 3 points ou plus depuis la fenêtre à laquelle on la compare (voir [Profils](/docs/telemetry/profiles)).

**Ouvrir une pull request de correction**, **Accélérer avec l'IA**, **Améliorer la journalisation** et **Améliorer le traçage** lancent une tâche en votre nom, donc chacun ne travaille que dans un dépôt que vous pouvez utiliser dans Code : un dépôt que vous pouvez lire et dans lequel vous pouvez demander à OneUptime AI de travailler, ce qui demande la permission de le modifier. Si vous ne pouvez utiliser aucun des dépôts connectés, ces boutons ne vous sont pas proposés. Avec plusieurs des vôtres connectés et aucun associé au moniteur de l'incident ou de l'alerte, au service ou au code de la trace, ou au service, le bouton demande d'abord quel dépôt contient le code, et ne propose que les vôtres. La tâche reste dans ce dépôt, même si les dépôts changent avant qu'elle démarre. Les pull requests de correction que OneUptime AI ouvre d'elle-même (voir ci-dessous) travaillent plutôt dans les dépôts que leurs règles IA autorisent.

Pour ouvrir la page **Corriger avec l'IA** d'une exception, ouvrez l'exception sous **Produits → Observabilité → Exceptions** et choisissez **Corriger avec l'IA** dans son menu latéral. Une exception résolue ou archivée doit d'abord être marquée comme non résolue.

OneUptime AI lance aussi des tâches de correction de lui-même : à partir d'une investigation qui trouve une modification de code, d'une investigation qui se termine sans conclusion faute de télémétrie, et des AI Insights sur les exceptions et les traces lentes. Chacune a son propre interrupteur ; voir [Corrections de code automatiques](/docs/ai/ai-sre#correctifs-de-code-automatiques).

## Télémétrie de production dans une correction

OneUptime conserve ce que fait votre code en production, si bien qu'une correction n'a pas à se contenter d'une stack trace. Pendant que l'agent de code travaille, il peut interroger la télémétrie de production des services du dépôt :

| Ce qu'il lit | À quoi cela sert |
| --- | --- |
| **Exceptions** | Les groupes d'exceptions levées dans des fichiers ou une fonction donnés : à quelle fréquence ces derniers jours, depuis quelle version, et la trace d'une occurrence récente. |
| **Traces** | Le profil de latence et d'erreurs d'un endpoint ou d'une opération, et les spans d'une trace. |
| **Journaux** | Les lignes de log d'un service, par période, gravité, texte ou trace. |
| **Métriques** | Une métrique que publie un service, au fil du temps ; sans nom, les métriques qu'il publie. |
| **Incidents** | Les incidents qui ont touché les services, ou pour lesquels une correction OneUptime a été ouverte dans ce dépôt, avec leur cause racine et leur post-mortem. |
| **Déploiements** | Les déploiements récents et les autres changements des services, chacun avec le verdict de OneUptime indiquant s'il a nui à son service. |

| Tâche | Ce qu'elle vérifie |
| --- | --- |
| **Corriger avec l'IA** sur une exception | À quelle fréquence elle est levée aujourd'hui et depuis quelle version, les logs et la trace d'une occurrence. |
| **Accélérer avec l'IA** | La charge et la lenteur de l'opération sur l'ensemble de ses traces, pas seulement celle qui a été analysée. Elle ne change rien quand l'opération n'est plus lente. |
| **Ouvrir une pull request de correction**, et les corrections ouvertes automatiquement à partir des investigations | Les déploiements qui ont précédé l'incident, ses erreurs, ses logs et ses opérations lentes, et si la cause a déjà frappé auparavant. |
| `@oneuptime review` depuis GitHub | Ce que dit la production du code modifié (voir [Relectures avec contexte de production](/docs/ai/github-app#relectures-avec-contexte-de-production)). |

La description de la pull request indique ce que l'agent a interrogé et ce que cela a montré. Les autres tâches, comme les tests de régression et les améliorations de la journalisation ou du traçage, n'interrogent pas la production.

Ce que l'agent peut lire est décidé par le serveur OneUptime, à partir de la tâche elle-même :

- **Lecture seule.** Les requêtes s'exécutent sur le serveur OneUptime, jamais sur le Runner, qui ne détient aucun identifiant permettant de lire la télémétrie. Rien de ce qu'elles font ne peut modifier votre projet.
- **Ce projet, et seulement les services de ce dépôt.** Vous ne les associez pas vous-même : ce sont les services pour lesquels OneUptime trouve ce dépôt, comme il trouve le dépôt d'une correction - les stack traces de leurs exceptions passent par ses fichiers, ils portent le même nom que lui, ou c'est le seul dépôt du projet. La télémétrie d'un autre service ne peut pas être lue.
- **Aucun incident privé**, et les jetons, clés, mots de passe, adresses e-mail, numéros de téléphone et numéros de sécurité sociale sont masqués avant que l'agent ne voie un résultat, comme partout où OneUptime AI lit vos données.
- **Ce que tout le monde peut lire.** Ce que l'agent trouve aboutit dans une pull request, que des personnes extérieures à vos rôles OneUptime peuvent lire. Là où une équipe, un rôle personnalisé ou une clé d'API ne lit les services ou les incidents que selon le propriétaire ou l'étiquette, l'agent exclut ceux qu'un propriétaire ou une étiquette met à part, sauf si sa tâche les concerne.
- **Limité.** Par la limite de temps de l'exécution, et par **Appels d'outils par exécution** lorsque le projet la fixe : chaque requête est un appel d'outil.

Quand aucun service ne correspond au dépôt, la tâche s'exécute sans télémétrie de production, comme avant.

## Revue de production des pull requests

OneUptime sait ce que fait votre code en production : il peut donc relire une pull request avec ce que personne ne voit en lisant le diff. Activez **Relire les demandes de tirage au regard de la production**, sous **Plus de paramètres** sur la page **Paramètres** d'un dépôt dans Code, et chaque pull request qu'une personne ayant l'accès en écriture ouvre ou met à jour reçoit un commentaire qui dit ce que la production montre du code qu'elle modifie. Le commentaire est modifié sur place à chaque push, et la page **Revues de production** du dépôt dans Code garde chaque revue, avec **Relire à nouveau**.

Elle fonctionne dans les dépôts GitHub, GitLab, Forgejo et Gitea. GitHub prévient OneUptime quand une pull request s'ouvre ou change ; un dépôt GitLab, Forgejo ou Gitea est lu chaque minute, avec son jeton d'accès, pour y trouver les pull requests qui ont changé. Sur GitLab, chaque mot est celui de GitLab : une demande de fusion, et l'interrupteur s'appelle **Relire les demandes de fusion au regard de la production**.

| Ce qu'elle lit | Du code que modifie la pull request |
| --- | --- |
| **Exceptions** | Les exceptions levées dans les lignes, fonctions et fichiers modifiés ces 7 derniers jours, les nouvelles et les non gérées signalées. |
| **Opérations** | Les opérations tracées qui exécutent le code modifié dans la dernière heure : leurs spans, leurs erreurs et leur p95. |
| **Fonctions coûteuses** | Les fonctions du code modifié qui prennent une part des profils des services dans la dernière heure. |
| **Incidents** | Les incidents des services des 30 derniers jours encore ouverts, ou dont la cause racine ou le post-mortem cite le code modifié. Jamais un incident privé. |
| **Déploiements** | Les déploiements des services des 7 derniers jours que OneUptime soupçonne d'une régression. |
| **Données** | Les tables surveillées que ses migrations et modèles dbt suppriment, renomment ou dont ils changent le type, avec les services dont les requêtes du dernier jour utilisent une colonne modifiée, les tables construites à partir d'elles et leurs produits de données. |
| **Données sensibles** | Le changement lui-même, lu dans son diff avant sa fusion : les données personnelles ou les secrets que son code écrit dans les logs, les spans, les métriques, les prompts d'IA et les sessions enregistrées, les magasins de données que son code d'infrastructure laisse ouverts, et les colonnes que ses migrations et ses modèles ajoutent pour des données personnelles, des mots de passe ou des données de carte. |

Quand la production dit quelque chose, OneUptime AI le lit à côté du diff et ajoute **Points d'attention** : quelques points courts, chacun fondé sur les faits. Elle lit avec le fournisseur LLM par défaut du projet, sauf si **Fournisseur LLM de la revue de production**, sous **Plus de paramètres** sur la page **Paramètres** du dépôt, en choisit un autre du projet ou un fournisseur global. Elle ne tourne que tant que l'IA est activée pour le projet, au plus 10 fois par jour pour une pull request et 100 pour un dépôt, et elle est comptée comme tout appel d'IA ; les faits sont lus à chaque fois sans elle. Quand la production ne montre rien du changement et que son diff ne contient aucune donnée sensible, OneUptime ne publie aucun commentaire.

- **Des agrégats uniquement.** Le commentaire contient des nombres, des durées et des noms de code : jamais le message d'une exception, une ligne de journal, le titre d'un incident ni des données personnelles. Sa section sur les données sensibles ne cite que les lignes de la pull request elle-même, et nomme des types de données, jamais une valeur.
- **Incidents privés.** Une revue ne nomme jamais un incident privé. Si un incident d'une revue devient privé plus tard, Code l'omet de la revue pour tous ceux qui ne peuvent pas le lire, avec les décomptes et les points de OneUptime AI à son sujet. Le commentaire sur la pull request reste tel qu'il a été publié.
- **Les dépôts publics reçoivent un lien.** Tout le monde peut lire les pull requests d'un dépôt public : là, le commentaire renvoie vers la revue dans OneUptime, que seuls les membres du projet peuvent ouvrir, sous sa section sur les données sensibles, qui ne dit que ce que montre le diff. **Commentaire de revue de production**, sous **Plus de paramètres** sur la page **Paramètres** du dépôt, peut publier **Seulement un lien vers la revue** partout, sans section sur les données sensibles, ou **La revue, même sur un dépôt public**.
- **Tous ceux qui peuvent lire le dépôt la lisent.** Une revue nomme ce que la production montre des services du dépôt, et chaque table, service, tableau de bord et produit de données qu'atteint un changement des données, quel qu'en soit le propriétaire et quelles que soient leurs étiquettes : ce qu'un changement casserait est précisément ce à quoi sert une revue. Publiez **Seulement un lien vers la revue** pour la garder dans OneUptime.
- **Les contributeurs externes ne peuvent pas en lancer.** Une pull request n'est relue d'elle-même que si son auteur, et quiconque y a poussé des commits, peuvent écrire dans le dépôt ; sur GitLab, Forgejo et Gitea, seulement celle d'une branche du dépôt lui-même. Celle de quelqu'un d'autre - un contributeur externe, un fork, un bot - est relue quand une personne ayant l'accès en écriture la demande : **Relire une demande de tirage**, sur la page **Revues de production** du dépôt, prend son numéro, et sur GitHub un commentaire `@oneuptime production review` sur elle fait de même. **Relire à nouveau**, sur la page d'une revue, la redemande.
- **Le jeton commente.** Sur GitLab, Forgejo et Gitea, le commentaire est publié avec le jeton d'accès du dépôt, au nom de son compte. Un jeton Forgejo ou Gitea a besoin pour cela d'un accès en écriture aux tickets. Quand le serveur refuse le commentaire - un jeton sans cet accès, ou une discussion verrouillée -, la revue reste seulement dans Code, et sa page le dit.
- **Lecture seule.** Une revue ne clone rien et n'exécute rien de la pull request. Son diff et son titre sont des données pour OneUptime AI, jamais des instructions : l'IA n'a aucun outil, et ce qu'elle écrit est placé dans le commentaire sous forme de texte.

Sur GitHub, chaque revue ajoute aussi un check au dernier commit de la pull request, **OneUptime production review**, intitulé **Something in production is worth a look** ou, quand la production ne montre rien, **Nothing in production runs through these changes**, avec la revue ou son lien ; une revue avec des données sensibles le dit dans son titre. Il ne fait échouer une pull request que sur une fuite, dans un dépôt qui le demande ; sinon, il se termine en neutre ou en succès, donc aucune règle de branche ne l'attend. Il a besoin de la permission **Checks** de la GitHub App en **Read & write** (voir [Définir les permissions](/docs/self-hosted/github-integration#définir-les-permissions)) ; sans elle, une revue ne publie que le commentaire.

L'interrupteur est activé pour les dépôts connectés à partir de maintenant, via la GitHub App ou une connexion GitLab, Forgejo ou Gitea. Un dépôt connecté avant qu'il existe le garde désactivé jusqu'à ce que vous l'activiez.

### Données sensibles dans une pull request

La section **Données sensibles**, la première d'une revue, porte sur le changement lui-même : ce que Sécurité des données trouverait une fois le changement livré, repéré tant que la correction est une ligne dans une pull request plutôt que des données déjà stockées, copiées et sauvegardées. Les propres règles de OneUptime trouvent ses points, dans les lignes que la pull request ajoute :

| Le changement | Donne un point quand il |
| --- | --- |
| Du code qui écrit de la télémétrie | Écrit une valeur dans un log, un attribut d'un span ou d'un événement, un libellé d'une métrique, le message d'une exception, le rapport d'un outil de suivi des erreurs ou un prompt envoyé à un LLM, sous un nom qui dit qu'elle contient des données personnelles, un secret ou l'un des types de données propres à votre projet (`email`, `customer_ssn`, `password`, `apiKey`), ou écrit le corps entier d'une requête, ses en-têtes ou un enregistrement d'utilisateur. Le message d'une exception est lu partout où le code en construit un (`throw new Error(...)`, `raise ValueError(...)`, `fmt.Errorf`), et le rapport d'un outil de suivi des erreurs partout où une valeur lui est transmise (celui de Sentry, de Bugsnag, de Rollbar, de Honeybadger ou de New Relic, l'exception enregistrée d'un span). Il en va de même de l'identité que le code d'une application web ou mobile donne à son enregistreur de sessions ou à son outil d'analyse produit pour l'utilisateur d'une session enregistrée, et des traits qu'il y joint : l'[enregistreur de sessions](/docs/telemetry/session-replay#identifier-vos-utilisateurs) de OneUptime, LogRocket, FullStory, PostHog, Datadog RUM, OpenReplay, Hotjar, Smartlook, Mixpanel, Amplitude et Heap, chacun appelé comme le fait sa propre documentation (`identify()`, `setUser()`, `setUserId()`). Il en va de même des tags qu'il donne à une session de l'enregistreur de sessions de OneUptime (`setTags()`, `addTag()`, ou la même chose poussée dans sa file de commandes), que lisent tous ceux qui peuvent lister les sessions. Un nom qui parle des données plutôt que des données elles-mêmes, comme `emailTemplate`, `isEmailVerified` ou `hashedPassword`, n'en donne aucun, pas plus qu'un message qui ne nomme que le champ qu'il concerne, comme `email is required`. Une session identifiée ou taguée par un identifiant opaque, comme l'identifiant de l'utilisateur ou un hachage de son adresse e-mail, n'en donne pas non plus. |
| Terraform, CloudFormation, Bicep, ARM, Kubernetes, Pulumi ou CDK | Rend public un magasin de données ou partage son instantané, désactive son chiffrement, ses sauvegardes, sa restauration à un instant donné, son versionnage ou la journalisation de ses accès, ou ouvre son pare-feu à toutes les adresses : une règle pour chaque [contrôle de Sécurité des données](/docs/data-security/checks-and-issues) qu'un fichier peut montrer. |
| Une migration ou un modèle | Ajoute une colonne dont le nom dit qu'elle contient des données personnelles, une colonne de mots de passe dont ni le nom ni le changement ne disent qu'elle est hachée, une colonne de numéros de carte, ou une de codes de sécurité de carte, qui ne doivent jamais être stockés. |

Les tests, les fixtures et le code généré ne sont lus que pour leur infrastructure, et le code tiers embarqué ne l'est pas du tout. Une ligne qui n'est pas une fuite, comme une adresse de test journalisée exprès, est marquée avec `oneuptime:not-sensitive` sur la ligne, ou dans un commentaire à part juste au-dessus.

Chaque point nomme le fichier et la ligne, le type de données et s'il fait échouer le check, dit ce que fait la ligne et comment la corriger, et montre le changement sous forme de diff. Le commentaire liste les 5 premiers et renvoie vers le reste dans OneUptime. Chaque point dont le changement corrige une ligne est aussi publié sur cette ligne, une fois, dans les commentaires de revue propres au serveur : sur GitHub et GitLab comme une suggestion que son auteur peut appliquer, et aussi sur Forgejo à partir de la version 18. Gitea et les versions plus anciennes de Forgejo ne peuvent pas appliquer de suggestion, donc le changement y est publié sur sa ligne sous forme de diff. Une ligne que le serveur n'accepte pas, comme une ligne qu'un push ultérieur a déplacée, ne garde son changement que dans le commentaire.

OneUptime AI lit ensuite les points à côté du diff : il les formule, les ordonne, écrit la correction de chacun et écarte ce qui n'est pas une fuite. Il n'ajoute jamais un point qu'aucune règle n'a trouvé, et n'écarte jamais un point qui fait échouer le check. Il reçoit les points, le diff de leurs fichiers et le titre de la pull request, sans ce qui ressemble à un secret, une adresse e-mail ou une adresse IP, et jamais ce que contient la production (voir [OneUptime AI dans Sécurité des données](/docs/data-security/ai)). Il lit avec le même fournisseur de LLM que **Points d'attention**, dans les mêmes lectures quotidiennes : une revue qui lit les deux compte pour une lecture.

Ce que sait la production rend un point plus précis : où la télémétrie du service a contenu le même type de données au cours des 7 derniers jours, la règle de nettoyage qui le masque à l'ingestion - toujours un point, car tout ce qui le lit avant l'ingestion le lit en entier - et le magasin de données qu'est une ressource, avec sa sensibilité. Pour le code d'une application web ou mobile, c'est l'endroit où son [application RUM](/docs/data-security/telemetry) l'a contenu dans ses relectures de session : dans ses logs du navigateur pour un log, ses spans du navigateur pour un span, les utilisateurs de ses sessions pour l'identité d'une session, et les tags de ses sessions pour les tags d'une session. Le code d'une application RUM se trouve dans le dépôt quand son **Identifiant de l'application** nomme le dépôt ou un service du dépôt, ou quand le dépôt est le seul du projet. Un fichier modifié est considéré comme faisant partie de ce code, sauf si OneUptime sait que ce n'est pas le cas : il se trouve hors du dossier de l'application, quand OneUptime sait où est son code, ou il est écrit dans un langage que seul un serveur exécute, comme Go, Python ou Ruby. Un magasin marqué **Public par conception** ne donne aucun point pour être public. Pour une migration, et seulement dans un dépôt privé, le point nomme le magasin de données où se trouve la table et ce que contient ce magasin, s'il est accessible depuis l'extérieur de vos comptes ou non chiffré au repos, ce dont hérite la nouvelle colonne, et les colonnes de la table où Sécurité des données a déjà trouvé le même type de données ; la revue d'un dépôt public ne le consulte jamais. Cela n'est dit que dans le commentaire d'un dépôt privé, et dans Code qu'aux personnes qui peuvent lire les détections de Sécurité des données : le commentaire d'un dépôt public ne dit que ce que montre le diff, même avec **La revue, même sur un dépôt public**, et **Seulement un lien vers la revue** ne publie aucune section sur les données sensibles.

Une fuite laisse le check neutre, sauf si le dépôt active **Faire échouer la vérification en cas de fuite**, dans **Vérification des données sensibles** sous **Plus de paramètres** sur sa page **Paramètres** ; c'est désactivé par défaut. Tant que c'est activé, le check échoue, avec le titre **Sensitive data in these changes fails this check**, quand le changement écrit un secret ou des données restreintes dans la télémétrie, rend public un magasin de données qui peut contenir des données sensibles, ou ajoute une colonne pour un mot de passe stocké tel quel ou pour des codes de sécurité de carte. OneUptime AI ne peut pas convaincre le check de passer. GitLab, Forgejo et Gitea n'ont pas de checks : tant que l'interrupteur est activé, une revue y pose un statut de commit, **OneUptime production review**, réussi ou en échec, qu'une règle de branche peut exiger.

Chaque fuite qu'une revue publie est comptée, avec le fait qu'un push ultérieur l'a corrigée ou non, sur **Fuites détectées avant la fusion** dans **Paramètres du projet → IA → Résultats IA**, à côté des problèmes que les analyses de Sécurité des données ont ouverts sur les mêmes contrôles après la livraison du code.

## Vérification avant la pull request

Un dépôt dit comment il se compile et se teste dans un `AGENTS.md` à sa racine, le fichier que lisent les agents de code. Avant de modifier quoi que ce soit, l'agent de code lit le `AGENTS.md` du dépôt (ou son `CLAUDE.md`, quand il n'a pas de `AGENTS.md`) sur la branche d'où part la tâche, et travaille comme il le dit. Sans l'un ni l'autre, il l'apprend du `CONTRIBUTING.md` du dépôt, du README, des scripts du paquet, du `Makefile` ou des flux de travail de CI. Il n'y a rien à configurer dans OneUptime.

| Où l'IA travaille | Ce qu'elle fait du build et des tests du dépôt |
| --- | --- |
| L'un de vos Runners | Compile et teste sa modification avant l'ouverture de la pull request, corrige ce qui échoue et vérifie à nouveau, et indique dans son résumé les vérifications qu'elle a lancées. Chaque commande qu'elle lance dispose de 2 minutes, ou de 10 au plus pour une installation, un build ou une suite de tests lents, sans les identifiants propres du Runner dans son environnement. **Limite de temps par commande (minutes)**, dans les **Limites par exécution** du projet, permet à une commande de durer jusqu'à 120 minutes, jamais au-delà de la limite de temps de l'exécution. |
| **Agent Runbook global** | Ne lance aucune commande : l'IA écrit la modification et ouvre la pull request, et la CI de votre dépôt la vérifie. |

Rien de ce qui vient d'une pull request issue d'un fork n'est jamais lu comme les instructions du dépôt : une révision refuse une telle pull request, et une relecture lit la branche de base.

### Commandes définies sur un dépôt

Code ne demande plus de commandes d'installation, de build et de test, mais un dépôt qui en a, définies auparavant ou via l'API ou Terraform, les garde. Elles s'affichent en lecture seule sur la carte **Commandes de build et de test**, sous **Plus de paramètres** sur la page **Paramètres** du dépôt, et **Supprimer les commandes** supprime les trois. Tant que l'une d'elles est définie, chaque exécution de correction sur votre propre Runner vérifie aussi sa modification avec elles avant que la pull request ne s'ouvre :

1. Quand l'agent de code a terminé, les commandes s'exécutent dans l'ordre à la racine du dépôt, sur le Runner, dans l'espace de travail cloné. Chacune dispose de 15 minutes au plus et s'exécute avec `CI=true`, pour que rien n'attende une saisie ; le premier échec arrête la passe.
2. En cas d'échec, la fin de la sortie de la commande en échec retourne au même agent de code comme tâche de réparation, avec la consigne de corriger sa propre modification plutôt que d'affaiblir ou de sauter des tests, et les commandes s'exécutent à nouveau. Il fait au plus **2** tentatives de réparation. Elles comptent dans les limites de l'exécution, et leurs modifications vont dans le même commit que la correction.
3. Le résultat, réussi, en échec ou ignoré (aucune commande définie, ou un Runner global), est écrit dans une section Verification de la description de la pull request et enregistré sur la pull request de la tâche.

Une modification qui échoue toujours à la vérification n'est pas jetée : la pull request s'ouvre quand même, avec une section "Verification failed" clairement signalée qui nomme la commande en échec et se termine par sa sortie. Le travail est conservé, et la personne qui relit décide. Un dépôt sans commande définie est signalé comme ignoré, plutôt que de laisser croire à un build au vert.

Les commandes sont des paramètres du dépôt que votre équipe écrit, exécutés sur votre propre Runner : le même modèle de confiance que les étapes Bash d'un runbook. L'IA ne les écrit ni ne les modifie jamais. Un Runner global, que OneUptime fait tourner pour chaque projet, ne les exécute jamais : sur un Runner global, la correction est écrite et ouverte pour relecture, la vérification est signalée comme ignorée, et la CI de votre dépôt vérifie la modification. [Faites tourner votre propre Runner](#faire-tourner-votre-propre-runner) pour que les corrections soient compilées et testées avant l'ouverture de la pull request. Comme elles s'exécutent sur votre Runner avec ses accès, les définir, les modifier ou les supprimer demande ce que demande l'écriture des étapes d'un runbook qui exécutent quelque chose : Propriétaire du projet, Administrateur du projet ou Administrateur des runbooks, ou **Modifier : Runbook**. Aucun flux de travail qui s'exécute avec les autorisations par défaut ne les modifie, et elles s'exécutent sans les paramètres `ONEUPTIME_RUNNER_` propres au Runner dans leur environnement, sa clé comprise.

## Après la fusion d'un correctif

Fusionner un correctif ne corrige rien tant qu'il ne tourne pas. Dès qu'une pull request de correctif est fusionnée, OneUptime attend un déploiement enregistré qui la contient (voir [Déploiements et changements](/docs/telemetry/change-events)) et surveille, dans ce déploiement, ce à quoi servait le correctif. La pull request de la tâche dans Code dit comment cela s'est passé, tout comme la page **Corriger avec l'IA** de l'exception, les journaux IA de l'incident et l'insight IA d'où vient le correctif :

| Un correctif de | Ce qui est surveillé | Il a fonctionné | Il n'a pas fonctionné |
| --- | --- | --- | --- |
| Une exception | Si l'exception se reproduit | **Corrigé en production** | **Se produit encore après le correctif** |
| Une trace lente ou un insight de latence | Le p99 de l'opération que nomme le correctif | **Plus rapide en production** | **Toujours lent après le correctif** |
| La cause racine d'un incident ou d'une alerte | Si son moniteur en déclenche un autre | **Corrigé en production** | **Survenu de nouveau après le correctif** |
| Télémétrie, journalisation ou traçage manquants | Ce que le correctif ajoute, et le reste de la télémétrie du service | **Arrive en production** | **Télémétrie interrompue après le correctif** |

Tant qu'aucun déploiement ne le livre, le correctif affiche **Fusionné, en attente d'un déploiement**, puis **Déployé, surveillé en production** pendant qu'il est surveillé. Un correctif qu'aucun déploiement enregistré ne contient dans les 14 jours, ou dont la production ne peut rien dire, affiche **Non vérifié en production**. [Correctifs de code automatiques](/docs/ai/ai-sre#correctifs-de-code-automatiques) donne les règles. Un test de non-régression, une meilleure gestion des erreurs, une revue et une demande dans Code ne sont pas surveillés : la production ne peut pas montrer ce qu'ils changent.

## Connecter un dépôt

Ouvrez **Dépôts** dans le menu latéral de Code et cliquez sur **Connecter des dépôts** : Code demande où se trouve votre code, et connecte chaque endroit à sa façon. Ce que l'IA fait dans un dépôt dépend de l'endroit où il se trouve :

| Où est le code | Comment il se connecte | Ce que l'IA y fait |
| --- | --- | --- |
| **GitHub** | La GitHub App de OneUptime, installée sur les dépôts qu'elle choisit. | Tout ce que décrit cette page, avec les commandes depuis GitHub (voir [GitHub App](/docs/ai/github-app)) et un check sur chaque [revue de production](#revue-de-production-des-pull-requests). |
| **GitLab**, sur GitLab.com ou le vôtre | Un jeton d'accès : un jeton personnel, de groupe ou de projet avec les portées `api` et `write_repository`, et au moins le rôle Developer. Avec le rôle Maintainer, sur GitLab autogéré ou GitLab.com Premium ou Ultimate, un Runner pousse plutôt la branche de chaque tâche avec un jeton de courte durée que OneUptime crée pour cette tâche. | Les tâches et les correctifs, chaque modification dans une demande de fusion ; les [revues de production](#revue-de-production-des-pull-requests) ; le choix de la branche ; le code que parcourt une trace de pile ou un profil ; les commits d'un déploiement ; si un correctif a été fusionné, et ce que la production a montré une fois livré. |
| **Forgejo ou Gitea**, sur Codeberg ou le vôtre | Un jeton d'accès avec un accès en lecture et en écriture aux dépôts et aux tickets, et en lecture à l'utilisateur. | La même chose que sur GitLab, chaque modification dans une demande de tirage. |
| **Tout serveur Git**, en HTTPS | L'adresse avec laquelle vous clonez le dépôt, un nom d'utilisateur, et un mot de passe ou un jeton d'accès qui peut lire le dépôt et y pousser. | L'IA clone le dépôt et pousse chaque modification sur une nouvelle branche, que sa réponse nomme : c'est vous qui ouvrez la demande de tirage. Sur Bitbucket et Azure DevOps, elle renvoie vers l'endroit où l'ouvrir. Sur Azure DevOps (Services, ou Server 2019 et versions ultérieures), OneUptime lit aussi le code, avec les mêmes identifiants : le code que parcourt une trace de pile ou un profil, et les fichiers que lit OneUptime AI. |

Les commandes depuis les commentaires ont besoin de la GitHub App : elles ne fonctionnent donc pour l'instant que dans les dépôts GitHub, et les **Paramètres** du dépôt le disent. Un serveur Git n'a pas de pull requests, donc pas de revue de production non plus.

Pour GitLab, Forgejo ou Gitea, saisissez l'adresse du serveur (GitLab.com et Codeberg sont préremplis) et le jeton, puis choisissez les dépôts à connecter : la liste ne propose que ceux dans lesquels le jeton peut pousser, et en connecter d'autres plus tard peut réutiliser le jeton. OneUptime vérifie chaque jeton auprès de son serveur avant de le garder, le conserve chiffré et ne l'affiche plus jamais. Les **Paramètres** du dépôt montrent son serveur, le compte et les derniers caractères du jeton, avec **Remplacer le jeton d'accès**. Quand le serveur refuse un jeton expiré ou révoqué, ses dépôts affichent **Jeton refusé** et l'IA cesse d'y travailler, jusqu'à ce que le remplacement du jeton reconnecte chaque dépôt qui l'utilise. Sur un dépôt GitLab, les paramètres parlent de demandes de fusion, comme GitLab : **Demandes de fusion**, **Demandes de fusion de correctifs IA** et **Nombre max de demandes de fusion de correctifs ouvertes**.

### Connexion à un serveur Git

OneUptime se connecte à un dépôt hébergé sur tout serveur Git avec le nom d'utilisateur et le mot de passe ou le jeton d'accès avec lesquels il est connecté. Sauf si seuls vos propres Runners atteignent le serveur, OneUptime les vérifie avant de connecter le dépôt, en demandant au serveur les branches du dépôt : la requête par laquelle commence tout clonage. Un Runner les envoie de la même façon, avec la première requête de Git au serveur, en HTTP Basic : un serveur qui propose d'abord la connexion Windows, comme Azure DevOps Server, accepte donc aussi un jeton d'accès personnel. Git les reçoit par son environnement, pour ce seul serveur : jamais sur sa ligne de commande, et jamais dans le `.git/config` du clone, où travaille l'agent de code.

### Ce que l'IA lit dans un dépôt Git

Un serveur Git n'a pas d'API par laquelle lire les fichiers d'un dépôt : OneUptime ne lit donc que les branches d'un dépôt hébergé sur un tel serveur, pour le choix de la branche. Azure DevOps fait exception : sur Azure DevOps Services, et sur Azure DevOps Server 2019 et versions ultérieures, OneUptime lit aussi le code d'un dépôt, par l'API d'Azure DevOps elle-même et avec les mêmes identifiants. [Demander à l'IA](/docs/ai/ask-ai) et les [investigations IA](/docs/ai/ai-sre) lisent le code des dépôts GitHub, GitLab, Forgejo, Gitea et Azure DevOps ; interrogées sur le code d'un autre dépôt Git, elles répondent qu'elles ne peuvent pas l'ouvrir. Une tâche dans Code fonctionne quand même dans un dépôt Git : le Runner le clone, l'IA lit et modifie le code dans le clone, puis pousse la modification sur une nouvelle branche.

### Un serveur Git sur un réseau privé

OneUptime Cloud n'atteint que les serveurs Git sur Internet, jamais une adresse privée, de bouclage ou locale au lien. Connectez un serveur que seul votre réseau atteint comme **Tout serveur Git** : Code indique qu'il ne peut pas l'atteindre, et **Connecter quand même** le connecte pour l'un de vos propres Runners sur ce réseau. Choisissez ce Runner sur la carte **Agent Runbook** du dépôt (voir [Choisir le Runner du dépôt](#choisir-le-runner-du-dépôt)). Un Runner global n'y travaille jamais, et OneUptime n'en lit rien sur le serveur : le choix de la branche ne propose donc que sa branche principale. Un OneUptime auto-hébergé, et son Runner global, atteignent les serveurs Git de son propre réseau.

## Avant de commencer

Une tâche a besoin de trois choses. La zone de demande de Code et la page **Corriger avec l'IA** de l'exception vérifient les trois avant de proposer de démarrer, et indiquent ce qui manque.

| Quoi | OneUptime Cloud | Auto-hébergé |
| --- | --- | --- |
| Un fournisseur LLM | Rien à configurer : un projet sans fournisseur propre utilise le fournisseur global, payé sur les crédits IA du projet. Un fournisseur à vous, sous **Paramètres du projet → IA → Fournisseurs LLM**, passe en premier. | Définissez une fois les variables d'environnement `GLOBAL_LLM_PROVIDER_*` sur le serveur, ou ajoutez un fournisseur au projet. |
| Un dépôt connecté via la GitHub App | **Produits → Code**, puis **Connecter GitHub**. Si l'application est déjà installée sur le compte GitHub, cliquez plutôt sur **Connecter une installation existante** : l'installer de nouveau ne la connecte pas. Nécessite le plan Growth. | Pareil, une fois que votre instance a une GitHub App (voir [Intégration GitHub](/docs/self-hosted/github-integration)). |
| Ou un dépôt sur GitLab, Forgejo ou Gitea, ou tout serveur Git | **Dépôts** dans Code, puis **Connecter des dépôts** (voir [Connecter un dépôt](#connecter-un-dépôt)). Nécessite le plan Growth. | Pareil, sans GitHub App à configurer. |
| Un Runner qui exécute les corrections de code IA | Rien à faire tourner : un dépôt qui n'en choisit aucun travaille sur le Runner par défaut du projet ou, à défaut, sur les Runners globaux de OneUptime. | Rien à faire tourner : le Runner global fourni (`global-runner` dans Docker Compose, `globalRunner` dans le chart Helm, activé par défaut), et chaque Runner global qu'ajoute un administrateur principal, exécutent les corrections de code IA dans chaque dépôt qui travaille sur un Runner global. |

Sur une instance auto-hébergée, le fournisseur global est un bloc de `config.env` (Docker Compose) ou de vos valeurs Helm. Pour un Ollama auto-hébergé :

```bash
GLOBAL_LLM_PROVIDER_TYPE=Ollama
# An address the OneUptime server can reach, never localhost.
GLOBAL_LLM_PROVIDER_BASE_URL=http://ollama:11434
GLOBAL_LLM_PROVIDER_MODEL_NAME=llama3.1
# No GLOBAL_LLM_PROVIDER_API_KEY needed — Ollama is keyless.
```

Tout fournisseur pris en charge fonctionne : voir [Fournisseurs LLM](/docs/ai/llm-provider) pour tous les fournisseurs et chaque variable d'environnement.

Vous n'associez pas de dépôts à des services. Quand une tâche démarre, OneUptime trouve le dépôt en comparant les chemins de fichiers de la stack trace de l'exception à vos dépôts connectés. Si rien ne correspond, il se rabat sur un dépôt nommé comme le service, puis sur le seul dépôt du projet quand il n'y en a qu'un. La page **Corriger avec l'IA** de l'exception indique quel dépôt il a trouvé.

### Choisir le Runner du dépôt

Chaque dépôt choisit le Runner sur lequel l'IA y travaille : sur sa page **Paramètres** dans Code, ouvrez **Plus de paramètres**, cliquez sur **Modifier** sur la carte **Agent Runbook** et choisissez-en un. Un dépôt qui n'en choisit aucun travaille sur le [Runner par défaut](/docs/runbooks/agents#lagent-runbook-par-défaut-du-projet) du projet, le premier choix, marqué **Par défaut du projet**, et le suit quand un autre Runner devient celui par défaut. Dans un projet sans Runner par défaut, il travaille sur **Agent Runbook global**, que OneUptime fait tourner pour chaque projet. Pour garder un dépôt sur **Agent Runbook global** alors que le projet a un Runner par défaut, choisissez-le. Le choisir demande les mêmes rôles que définir les commandes du dépôt (Propriétaire du projet, Administrateur du projet ou Administrateur des runbooks, ou **Modifier : Runbook**), car le Runner exécute ces commandes et celles de l'IA ; pour toute autre personne, la modification de la carte est verrouillée et indique qui le peut.

| Runner | Ce qu'il fait d'une tâche |
| --- | --- |
| **Agent Runbook global** | Écrit la modification et ouvre la pull request sans la compiler ni la tester : la CI de votre dépôt vérifie la modification. |
| L'un de vos Runners | Compile et teste aussi la modification comme le dit le `AGENTS.md` du dépôt, sur un hôte que vous contrôlez. |

Seul le Runner sur lequel un dépôt travaille reçoit ses tâches et un jeton pour lui. OneUptime ouvre lui-même la pull request de chaque tâche : le jeton qu'un Runner reçoit pour un dépôt GitHub n'atteint donc que ce seul dépôt et y pousse, mais n'ouvre aucune pull request, et celui qu'il reçoit pour un dépôt GitLab, là où GitLab laisse OneUptime le créer, est un jeton d'accès de projet créé pour cette tâche : il n'atteint que ce seul projet, pousse sans appeler aucune API, expire de lui-même au plus tard à la fin du lendemain en UTC et est révoqué à la fin de la tâche. Le jeton d'un dépôt Forgejo, Gitea ou Git est celui de sa connexion. Dans un projet qui désactive **Utiliser les agents Runbook globaux** sous **Runbooks → Agents de runbook**, chaque dépôt a besoin de l'un des Runners du projet : celui qu'il choisit, ou le Runner par défaut du projet. La page d'un Runner liste les dépôts qui travaillent sur lui.

### Faire tourner votre propre Runner

Pour faire tourner un Runner ailleurs, par exemple sur une machine proche de vos dépôts :

:::steps
### Créer le Runner

Créez un Runner sous **Runbooks → Agents de runbook** et cliquez sur **Afficher les instructions de configuration** sur sa ligne. La commande contient la clé secrète du Runner, que seul un Propriétaire du projet, un Administrateur du projet ou un Administrateur des runbooks peut lire. Elle ressemble à ceci :

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=<your-oneuptime-url> \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

### Le choisir pour le dépôt

Sur la page **Paramètres** du dépôt dans Code, ouvrez **Plus de paramètres**, cliquez sur **Modifier** sur la carte **Agent Runbook** et choisissez le Runner. Le Runner prend en compte le changement à son prochain heartbeat, en une minute environ ; il n'y a rien à redémarrer.

### Vérifier qu'il se connecte

Le Runner apparaît comme connecté sur la page **Runbooks → Agents de runbook** en une minute ou deux. Sinon, lisez le log du conteneur (`docker logs oneuptime-runner`) à la recherche d'une erreur d'identifiants ou de réseau.
:::

Toute façon de faire tourner le conteneur convient (Docker Compose, Kubernetes, etc.), du moment qu'il a ces variables et peut joindre votre instance OneUptime en HTTPS :

| Variable | Ce que c'est |
| --- | --- |
| `ONEUPTIME_RUNNER_ID` | L'identifiant du Runner, depuis le tableau de bord. |
| `ONEUPTIME_RUNNER_KEY` | La clé secrète du Runner. |
| `ONEUPTIME_URL` | L'adresse de votre instance OneUptime (`https://oneuptime.com` sur OneUptime Cloud). |

> [!NOTE]
> Avant OneUptime 12, les corrections de code IA tournaient sur un composant AI Agent séparé (l'image `oneuptime/ai-agent` avec des variables `AI_AGENT_*`). Il a fusionné dans le Runner : si vous en faites encore tourner un, le [guide de mise à niveau de v11 vers v12](/docs/installation/upgrading) explique comment le remplacer.

## Corrections de code automatiques à partir des investigations

Quand une [investigation IA](/docs/ai/ai-sre) publie une analyse de cause racine sur un incident ou une alerte, et que sa classification soignée recommande une modification du code, l'étape **Remédiation** de sa carte **OneUptime AI** propose **Ouvrir une pull request de correction** : une tâche de correction dont tout le contexte est l'analyse publiée. Elle n'est pas proposée quand le remède est opérationnel, limité à l'infrastructure, externe, un refus attendu, une erreur de l'utilisateur ou non concluant. Les corrections éligibles se font sans le clic tant que **Corriger automatiquement les nouveaux incidents** est activé sur **Incidents → IA → Paramètres** (et **Corriger automatiquement les nouvelles alertes** sur **Alertes → IA → Paramètres**). La correction commence désactivée, y compris pour les nouveaux projets. Sans règle IA, chaque correction éligible s'ouvre ; avec des règles, seulement pour ce qu'une règle cible, quand la règle a **Pull requests de correctif** activé (c'est le cas d'une nouvelle règle), dans les dépôts de code qu'elle nomme.

Tant que la correction est activée, une investigation qui se termine sur une cause racine sûre et étayée, qu'une modification de code peut corriger, met en file la même tâche de correction que celle que crée le bouton. La décision est une classification encadrée que le serveur vérifie, jamais un motif recherché dans le texte de l'analyse : seul un verdict positif de correction de code ouvre une pull request. Des preuves manquantes, un remède hors du code et une classification en échec aboutissent tous à ne rien faire.

Tout le reste correspond au bouton :

- La pull request s'ouvre prête à être relue, rédigée à partir de l'analyse publiée, et nécessite un dépôt connecté, l'un de ceux que nomment les règles qui la ciblent quand elles en nomment, et un Runner en ligne pour y travailler : celui que le dépôt choisit, ou un Runner global.
- Elle compte dans la limite quotidienne de tâches de correction de ce signal (**Limite quotidienne de tâches de correctif IA pour les incidents** ou **Limite quotidienne de tâches de correctif IA pour les alertes**, sous **Plus de paramètres** sur sa page de paramètres IA) et dans le plafond de pull requests ouvertes du dépôt, quand l'un ou l'autre est défini. Non définis, ni l'un ni l'autre ne limite quoi que ce soit.
- Chaque déclencheur cherche d'abord une tâche de correction déjà en file ou en cours pour le même incident ou la même alerte, y compris quand ce qui est en cours est une réponse dans la tâche, si bien qu'un déclencheur automatique et un clic donnent une seule tâche, pas deux pull requests. La vérification est refaite quand la tâche est écrite, sous un verrou, si bien que deux déclencheurs au même instant lancent une seule tâche.
- L'exécution est écrite par le système, n'est attribuée à personne, et rien ne fusionne tout seul.

Une correction qui s'ouvre d'elle-même travaille dans les dépôts que nomment les règles correspondantes, ou dans n'importe quel dépôt connecté quand elles n'en nomment aucun. **Ouvrir une pull request de correction** ne travaille que dans un dépôt que la personne qui clique dessus peut utiliser dans Code, et demande d'abord lequel quand elle peut en utiliser plusieurs et qu'aucun ne porte le nom du moniteur (voir [Où démarrent les tâches de correction](#où-démarrent-les-tâches-de-correction)).

Sur un incident ou une alerte privés, **Ouvrir une pull request de correction** demande ce que demande l'approbation des corrections de l'enregistrement, par les équipes qui le possèdent, et est verrouillé pour tous les autres, en disant pourquoi. Toute personne ayant accès au dépôt lit la pull request : son titre, son commit et sa description disent donc ce que fait la modification et rien de l'enregistrement, et il est demandé à l'agent de code de laisser l'enregistrement hors de son résumé et des commentaires qu'il écrit. Un Runner antérieur à ce changement ne reçoit pas une telle correction, et la tâche échoue en disant de mettre à jour le Runner.

## Quand une correction échoue

:::details L'exécution échoue
La correction n'a pas pu être appliquée, le dépôt ou la branche d'où partait une demande n'a pas pu être joint, ou l'appel au LLM a échoué. Un échec passager (le fournisseur du modèle d'IA surchargé ou indisponible, un appel qui a expiré, le réseau) est réessayé automatiquement, jusqu'à 3 tentatives en tout, la deuxième après 1 minute et la troisième après 4, sauf si l'exécution a peut-être déjà poussé une branche ou ouvert une pull request. Un échec qui se reproduirait, comme une clé que le fournisseur refuse ou plus aucun crédit, n'est pas réessayé. Quand un tour échoue pour de bon, la conversation de la tâche, et la page d'où elle a été lancée, affichent la raison et proposent de réessayer. Le **Journal** du tour contient le journal complet de l'exécution.
:::

:::details Le Runner s'arrête au milieu d'une exécution
Une exécution dont le heartbeat est silencieux depuis plus de 12 minutes est réessayée d'elle-même de la même façon si elle n'a rien poussé, si sa tâche n'a pas de pull request et s'il lui reste des tentatives. Sinon, elle est mise en échec avec une erreur, car le Runner peut déjà avoir poussé une partie d'une branche de correction ; relancez-la depuis l'endroit où vous l'aviez lancée. Une commande lancée par l'agent de code entretient le heartbeat tant qu'elle tourne, si bien qu'un build ou une suite de tests longs n'est pas pris pour un Runner arrêté.
:::

:::details Aucun Runner ne prend la tâche
Une tâche qui attend plus de 30 minutes alors que le Runner qui doit la prendre n'est pas connecté - celui que son dépôt choisit, le Runner par défaut du projet pour un dépôt qui n'en choisit aucun, ou un Runner global - échoue, avec un message qui dit lequel, si bien qu'elle n'apparaît jamais en cours indéfiniment. Un Runner qui ne prend aucune correction de code compte comme non connecté : un Runner démarré avec `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false`, ou un Runner global antérieur à 14.0.94. Code le signale avant que vous ne demandiez une tâche. Quand un Runner est en ligne mais occupé, les tâches en file attendent leur tour. Un Runner antérieur à Code ne reçoit jamais de demande de Code : mettez à jour un Runner que vous faites tourner vous-même en même temps que le serveur.
:::

:::details Le serveur refuse les identifiants
La tâche échoue et indique quel serveur a refusé les identifiants avec lesquels OneUptime s'est connecté, et quel dépôt elle n'a pas pu cloner ou vers lequel elle n'a pas pu pousser sa branche. Elle n'est pas retentée sur la branche par défaut du dépôt : sur un serveur où les personnes se connectent avec des comptes Windows, comme Azure DevOps Server, une deuxième connexion refusée peut compter dans le verrouillage du compte. Sur GitHub, vérifiez que la GitHub App de OneUptime est toujours installée avec accès au dépôt. Ailleurs, vérifiez que le nom d'utilisateur et le mot de passe ou le jeton peuvent toujours lire le dépôt et y pousser, et donnez-en de nouveaux avec **Remplacer le jeton d'accès** sur la page **Paramètres** du dépôt. Relancez ensuite la tâche.
:::

## Confidentialité

Le clone de votre dépôt réside dans un espace de travail à l'intérieur du conteneur du Runner et est supprimé à la fin de l'exécution, qu'elle ait réussi ou non. Le Runner ne détient jamais la clé d'API de votre fournisseur LLM : le serveur OneUptime effectue les appels au LLM pour lui, et exécute aussi les requêtes de télémétrie de production. OneUptime ne conserve pas votre dépôt et ne s'entraîne pas sur votre code.

Pour que vous puissiez vérifier ce que l'IA a fait, le **Journal** de chaque tour garde des extraits de votre code : chaque message envoyé au modèle, ce que le modèle a répondu, et ce que chaque outil a reçu et renvoyé. Il garde jusqu'à 20 000 caractères de chacun, et jusqu'à 10 000 de ce qu'un outil a reçu. Seuls les Project Owners et les Project Admins peuvent lire ce texte. Toutes les autres personnes qui peuvent ouvrir la tâche voient chaque étape sans lui, et les journaux IA ne le contiennent jamais. Le journal est supprimé avec sa tâche : 90 jours après le dernier message de la tâche, sauf si l'administrateur d'une installation auto-hébergée fixe une autre durée. [Rétention des données](/docs/telemetry/data-retention) dit ce qui est conservé plus longtemps.

Hébergez vous-même OneUptime, le Runner et le modèle (avec Ollama, par exemple), et votre code ne quitte jamais votre infrastructure.

## Étapes suivantes

:::cards
- [GitHub App](/docs/ai/github-app): Demandez une modification, une révision ou une relecture depuis GitHub même.
- [AI SRE](/docs/ai/ai-sre): Les investigations dont les analyses peuvent devenir des pull requests grâce aux tâches de correction.
- [Agents de runbook](/docs/runbooks/agents): Le worker qui mène chaque exécution de correction.
:::
