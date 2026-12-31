# Surveillance des traces

Un moniteur de traces compte, sur une fenêtre de temps, les spans que vos services envoient à OneUptime et qui correspondent à vos filtres – nom de span, statut, service, attributs. Quand ce nombre remplit vos critères, il change le statut du moniteur, crée une alerte ou déclare un incident. Servez-vous-en pour alerter sur les requêtes en échec vers un endpoint, sur un pic de spans en erreur ou sur un service qui a cessé d'envoyer des traces.

:::cards
- [Créer le moniteur](#créer-un-moniteur-de-traces): Choisir les spans à compter et quand alerter.
- [Codes de statut de span](#codes-de-statut-de-span): Ce que signifient OK, ERROR et UNSET, et sur lequel filtrer.
- [Comment il est évalué](#comment-il-est-évalué): La fenêtre de temps, le décompte et le cycle d'une minute.
- [Critères](#critères): Seuils, détection d'anomalies et valeurs par défaut.
:::

## Fonctionnement

```mermaid title="Chaque minute, un moniteur de traces compte et vérifie"
flowchart TB
    App["Vos services"] -->|OpenTelemetry| Store[("Spans dans OneUptime")]
    Store --> Count["Compter les spans correspondants<br/>dans la fenêtre de temps"]
    Count --> Check{"Critères remplis ?"}
    Check -->|"Première correspondance"| Act["Changer le statut,<br/>alerte ou incident"]
    Check -->|Aucun| Default["Statut par défaut"]
```

Chaque minute, OneUptime compte les spans qui correspondent aux filtres du moniteur et ont commencé dans sa fenêtre de temps. Il compare ce nombre aux critères du moniteur de haut en bas, et le premier critère qui correspond décide de ce qui se passe. Si aucun ne correspond, le moniteur revient à son statut par défaut.

## Avant de commencer

- Vos services envoient des traces à OneUptime via OpenTelemetry. Voir [OpenTelemetry](/docs/telemetry/open-telemetry).
- Cherchez le nom exact du span à surveiller dans l'explorateur de traces : les noms de span sont fixés par votre instrumentation, par exemple `POST /api/checkout` ou `GET`.

## Créer un moniteur de traces

:::steps
### Commencer un nouveau moniteur

Allez dans **Moniteurs** et cliquez sur **Créer un moniteur**. Ou bien, dans l'explorateur de traces, filtrez les spans dont vous voulez être informé et cliquez sur **Créer un moniteur** (la cloche) dans sa barre d'outils : le nouveau moniteur surveille d'emblée les services, les statuts, le nom de span et les attributs de l'explorateur. L'onglet **Traces** d'un service a le même bouton, et son moniteur surveille ce service.

### Choisir Traces

Sous **Type de moniteur**, cliquez sur **Plus de types de moniteurs** et choisissez **Traces** sous **Télémétrie**, ou tapez `traces` dans le champ de recherche. Saisissez un **Nom**, puis cliquez sur **Suivant**.

### Choisir ce dont le moniteur vous informe

Sous **De quoi ce moniteur doit-il vous informer ?**, choisissez **Trop de requêtes en échec** ou **Les requêtes s'arrêtent**. Chaque choix remplit les spans à surveiller et la règle, que vous pouvez modifier plus bas. Choisissez **Autre chose** pour les configurer vous-même.

### Choisir les spans à compter

Dans **Spans à surveiller**, renseignez **Statut du span** et **Le nom du span contient**. Un filtre laissé vide correspond à tous les spans. **Spans correspondants**, sous les filtres, montre les spans qu'ils sélectionnent en ce moment.

### Affiner (facultatif)

Ouvrez **Plus de champs** pour filtrer par service de télémétrie, entité d'infrastructure ou attribut, pour ne compter que les spans qui ont duré au moins un temps donné, ou pour lever une alerte par valeur d'un attribut avec **Regrouper par attributs**.

### Dire quand alerter

Dans **Quand alerter**, choisissez une **Condition**, le **Nombre de spans** et une **Fenêtre de temps**. La phrase en dessous redit la règle en termes simples. Le graphique sous cette phrase compte les spans correspondants dans chaque fenêtre au cours des dernières heures, trace le nombre de la règle sous forme de ligne et indique combien de fois la règle aurait alerté. Son bouton propose un nombre que la règle n'aurait pas dépassé sur cette période.

### Choisir ce qui se passe

Dans **Ce qui se passe**, choisissez **Créer une alerte**, **Déclarer un incident** ou **Les deux**, puis donnez-lui un titre et une gravité. Tant que la règle correspond, le moniteur affiche le statut indiqué sous **Plus de champs** ; quand elle ne correspond plus, le moniteur revient à son statut par défaut et l'alerte ou l'incident se résout de lui-même.

### Créer le moniteur

Cliquez sur **Créer un moniteur**. Le moniteur s'ouvre sur sa page **Vue d'ensemble**, et sa première évaluation a lieu dans la minute.
:::

> [!TIP]
> Pour être prévenu quand une fonctionnalité d'IA répond mal – réponses en échec, refusées, tronquées, vides, signalées ou lentes –, choisissez plutôt **IA / LLM** sous **Télémétrie**. Ce moniteur lit pour vous les appels d'IA de vos traces, sans filtre de span à écrire. Voir [Observabilité IA / LLM](/docs/telemetry/ai-llm-observability#être-prévenu-quand-lia-répond-mal).

## Ce qu'il interroge

| Champ | Ce qu'il sélectionne | Par défaut |
| --- | --- | --- |
| **Statut du span** | Les spans ayant l'un des statuts choisis : **Non défini**, **Ok** ou **Erreur**. | Vide : tous les statuts |
| **Le nom du span contient** | Les spans dont le nom contient ce texte, sans tenir compte de la casse. | Vide : tous les spans |
| **Fenêtre de temps** (dans **Quand alerter**) | Les spans commencés dans les 5 dernières secondes jusqu'aux 24 dernières heures. | **Dernières 5 minutes** |
| **Filtrer par service** (sous **Plus de champs**) | Les spans de l'un des services choisis. | Vide : tous les services |
| **Filtrer par entité d'infrastructure** (sous **Plus de champs**) | Les spans de l'un des hôtes, pods, conteneurs et autres entités choisis. | Vide : toutes les entités |
| **Filtrer par attributs** (sous **Plus de champs**) | Les spans dont les attributs remplissent chaque condition. Chaque condition a son propre opérateur, comme « égal à » ou « contient ». | Vide : aucune condition |
| **Dure au moins (ms)** (sous **Plus de champs**) | Les spans d'une durée égale ou supérieure à cette valeur, en millisecondes, comme 5000 pour un démarrage à froid de cinq secondes. | Vide : toute durée |
| **Regrouper par attributs** (sous **Plus de champs**) | Pas un filtre : un décompte, et une alerte ou un incident, par combinaison des valeurs de ces attributs. Voir [Une alerte par groupe](#une-alerte-par-groupe). | Vide : tous les spans correspondants comptent ensemble |

Tous les filtres que vous définissez doivent correspondre pour qu'un span soit compté. Les spans à l'origine d'une alerte ou d'un incident ouvert par le moniteur sont listés avec les mêmes filtres, **Dure au moins (ms)** compris, sous la forme d'un filtre **Durée** : ce sont donc bien les spans qu'il a comptés.

### Codes de statut de span

- **OK** — L'opération a été explicitement marquée comme réussie, par le code de l'application ou par un pipeline de traces
- **ERROR** — L'opération a rencontré une erreur
- **UNSET** — Aucun statut d'erreur n'a été défini. Il s'agit du statut par défaut d'OpenTelemetry

UNSET ne signifie pas que des données sont manquantes. L'instrumentation OpenTelemetry définit ERROR lorsqu'une opération échoue et laisse les spans réussis en UNSET, de sorte que sur un service en bonne santé, la plupart des spans sont UNSET. OneUptime les affiche en vert avec le libellé « Unset (no error) ». L'enregistrement d'une exception ne modifie pas le statut d'un span, si bien qu'un span en UNSET peut tout de même avoir des exceptions, qui sont listées avec le span. Pour alerter sur les échecs, filtrez sur ERROR. Pour compter tous les spans qui n'ont pas échoué, sélectionnez à la fois OK et UNSET.

Si vous souhaitez que les requêtes réussies s'affichent comme OK, ajoutez un pipeline de traces dans **Traces > Paramètres > Pipelines** avec la condition de filtre **Statut = Non défini** et un **Remappeur de statut** qui associe à Ok les valeurs de `http.response.status_code` telles que `200`.

## Comment il est évalué

- **Chaque minute.** Un moniteur de traces n'est pas vérifié par des sondes ; il n'a donc pas d'intervalle à régler ni de page **Sondes et intervalle**.
- **Un seul nombre par évaluation.** Le moniteur compte les spans qui correspondent à chaque filtre et ont commencé dans la **Fenêtre de temps** précédant l'évaluation. Avec **Dernières 5 minutes**, chaque évaluation remonte cinq minutes en arrière, si bien que les fenêtres d'évaluations successives se chevauchent. Un span compte selon son début, mais n'arrive qu'une fois terminé : choisissez une fenêtre plus longue que les requêtes les plus lentes que vous voulez repérer.
- **Aucun span, c'est un décompte de 0.** Un service qui cesse d'envoyer des traces produit 0, ce que recherche **Les requêtes s'arrêtent**.
- **L'indisponibilité d'OneUptime lui-même n'est pas un silence.** Tant que la fenêtre de temps contient une période où OneUptime lui-même ne recevait pas de données – il redémarrait, était mis à jour ou rattrapait un retard –, la vérification attend : le statut ne change pas, et aucun incident ni aucune alerte n'est ouvert ni résolu. Voir [Quand OneUptime ne reçoit pas de données](/docs/monitor/when-oneuptime-is-not-receiving).
- **Les critères de haut en bas.** Le premier critère qui correspond décide ; placez donc le plus grave en premier.

Chaque changement de statut est enregistré, avec sa raison, dans la **Chronologie de statut** du moniteur.

## Une alerte par groupe

Quand **Regrouper par attributs** est défini, le moniteur compte les spans correspondants par combinaison des valeurs des attributs, et chaque groupe lève sa propre alerte ou son propre incident et le résout de son côté. La recommandation **Device Stopped Reporting** d'une application mobile regroupe par `resource.app.installation.id`, soit un groupe par installation de l'application.

Un appareil qui cesse d'envoyer des spans ne laisse dans la fenêtre aucun span dont faire un groupe. Un moniteur regroupé dont la règle peut correspondre en l'absence de span, comme **Moins de** `1`, compte donc aussi pour 0 chaque groupe qui a envoyé des spans dans la semaine précédant la fenêtre et aucun dans celle-ci. Un groupe silencieux depuis plus longtemps que cette semaine disparaît, et son alerte se résout.

Quand aucun des groupes n'envoie de span, c'est toute l'application qui s'est tue, pas un appareil : aucun groupe n'alerte, et les alertes ouvertes restent ouvertes jusqu'à l'arrivée de spans. Un moniteur non regroupé, comme **App Stopped Reporting**, alerte dans ce cas. Chaque groupe est évalué à chaque vérification, jusqu'à 10 000 qui ont envoyé des spans et 10 000 qui se sont tus. Quand il y en a davantage, rien ne s'ouvre ni ne se résout pour les autres à cette vérification, et le journal du moniteur indique combien ils sont : resserrez les filtres du moniteur, ou regroupez par des attributs qui ont moins de valeurs.

## Critères

Les critères d'un moniteur de traces ont un seul **Type de filtre** : **Nombre de spans**, le nombre de spans qui ont correspondu dans la fenêtre. **Quand alerter** configure un critère, dont la **Condition** est **Plus de**, **Au moins**, **Moins de**, **Au plus**, **Exactement**, **Anormalement haut**, **Anormalement bas** ou **Anormalement haut ou bas**. Pour plusieurs critères, ou un critère avec plus d'un filtre, cliquez sur **Modifier en critères personnalisés** sous **Plus de champs** dans **Ce qui se passe** : chaque critère y a une **Condition de filtre** et, pour une condition de seuil, une **Valeur**.

| Condition de filtre | Correspond quand le nombre de spans est… |
| --- | --- |
| **Supérieur à** | au-dessus de la valeur |
| **Supérieur ou égal à** | égal ou supérieur à la valeur |
| **Inférieur à** | en dessous de la valeur |
| **Inférieur ou égal à** | égal ou inférieur à la valeur |
| **Égal à** | exactement la valeur |
| **Anormalement élevé** | au-dessus de la plage attendue pour cette heure de la semaine |
| **Anormalement bas** | en dessous de cette plage |
| **Anormal** | hors de cette plage, dans un sens ou dans l'autre |

Les conditions d'anomalie ne prennent pas de **Valeur**. Choisissez une **Sensibilité** – Faible, Moyen (la valeur par défaut) ou Élevé – et, dans les critères personnalisés, une **Fenêtre de référence** de 14 (la valeur par défaut), 28, 60 ou 90 jours. OneUptime convertit le décompte en taux par minute et le compare à des fenêtres de même durée autour de la même heure des semaines précédentes, aussi loin que remonte la **Fenêtre de référence** ; ce qui se passe maintenant n'entre jamais dans cette comparaison. La référence compte avec tous les filtres du moniteur, y compris ceux de nom de span et d'attributs. Un moniteur qui a l'un d'eux a besoin des spans stockés de plus de deux semaines : là où ils sont conservés moins longtemps, le critère reste en apprentissage et ne se déclenche jamais. Les minutes sans spans comptent aussi : un service souvent silencieux ne passe donc pas pour anormalement bas parce qu'il se tait. Une fenêtre ne passe pour anormalement haute que face aux fenêtres qui contenaient des spans, et seulement avec au moins 20, 10 ou 5 spans en sensibilité Faible, Moyen ou Élevé, de sorte que ni la rafale habituelle d'une tâche ni les premiers spans d'un service silencieux ne le déclenchent. Tant que les services du moniteur n'ont pas deux semaines d'historique, le critère est encore en apprentissage et ne se déclenche pas.

Un moniteur de traces créé dans « Créer un moniteur » commence avec la règle correspondant à ce que vous avez choisi sous **De quoi ce moniteur doit-il vous informer ?** :

| Choix | Règle | Ce qui se passe |
| --- | --- | --- |
| **Trop de requêtes en échec** | **Statut du span** **Erreur**, **Plus de** `10` sur **Dernières 5 minutes** | Crée une alerte, qui se résout d'elle-même |
| **Les requêtes s'arrêtent** | **Exactement** `0` sur **Dernières 10 minutes** | Déclare un incident, qui se résout de lui-même |

Un moniteur de traces créé via l'API ou Terraform n'a que les critères que vous lui donnez. Sans critère, il n'est jamais évalué et garde le statut avec lequel il a commencé. Ces deux-ci sont un point de départ :

| Critère | Filtre | Effet |
| --- | --- | --- |
| Vérifier si … est hors ligne | **Nombre de spans** **Égal à** `0` | Passe le moniteur hors ligne et déclare un incident, résolu automatiquement |
| Vérifier si … est en ligne | **Nombre de spans** **Supérieur à** `0` | Passe le moniteur en ligne |

## Exemple : des requêtes de checkout en échec

En cinq minutes, le service checkout enregistre 1 200 spans nommés `POST /api/checkout` : 1 150 UNSET, 20 OK et 30 ERROR. Le même moniteur compte des nombres très différents selon **Statut du span** :

| Statut du span | Span Count | Ce qu'il mesure |
| --- | --- | --- |
| **Erreur** | 30 | Les requêtes qui ont échoué |
| **Ok** | 20 | Seulement les requêtes que votre code a marquées comme réussies |
| **Non défini** et **Ok** | 1 170 | Chaque requête qui n'a pas échoué |
| Vide | 1 200 | Chaque requête |

Pour être alerté quand plus de 10 requêtes de checkout échouent en cinq minutes :

- **Le nom du span contient** : `POST /api/checkout`
- **Fenêtre de temps** : **Dernières 5 minutes**
- **Statut du span** : **Erreur**
- **Quand alerter** : **Plus de** `10`
- **Ce qui se passe** : **Déclarer un incident**

Avec 30 requêtes en échec, la règle correspond et l'incident est déclaré. Une fois cinq minutes passées avec 10 échecs ou moins, la règle ne correspond plus, le moniteur est de nouveau en ligne et l'incident se résout de lui-même.

## Dépannage

:::details Le moniteur ne compte aucun span pour mon endpoint
**Le nom du span contient** est comparé au nom du span, et l'instrumentation nomme souvent les spans serveur d'après la route (`POST /api/checkout`) ou seulement la méthode (`GET`). Trouvez le nom exact dans l'explorateur de traces. Ouvrez ensuite la page **Critères** du moniteur (sous **Configuration**) et cliquez sur **Modifier les critères** : **Spans correspondants** montre ce que les filtres sélectionnent en ce moment.
:::

:::details Les requêtes réussies ne sont pas comptées quand je filtre sur Ok
La plupart des instrumentations laissent les spans réussis en UNSET, pas en OK – voir [Codes de statut de span](#codes-de-statut-de-span). Sélectionnez à la fois **Non défini** et **Ok**, ou ajoutez le pipeline de traces décrit dans cette section.
:::

:::details Un span a une exception mais n'est pas compté comme erreur
L'enregistrement d'une exception ne modifie pas le statut d'un span. Filtrez sur **Erreur**, ou utilisez un [moniteur d'exceptions](/docs/monitor/exceptions-monitor) pour alerter sur les exceptions elles-mêmes.
:::

:::details Un critère d'anomalie ne se déclenche jamais
Il est encore en apprentissage : les services du moniteur n'ont pas encore deux semaines d'historique dans la **Fenêtre de référence**, ou le moniteur filtre par nom de span ou par attribut et ses spans ne sont pas conservés plus de deux semaines. Sur un moniteur avec **Regrouper par attributs**, les conditions d'anomalie ne correspondent jamais ; utilisez-y un seuil.
:::

## Étapes suivantes

:::cards
- [Surveillance des exceptions](/docs/monitor/exceptions-monitor): Alerter sur les exceptions que vos services enregistrent.
- [Surveillance des journaux](/docs/monitor/logs-monitor): Alerter sur le volume et le contenu des journaux.
- [Syntaxe de recherche](/docs/telemetry/search-syntax): Trouver les noms et les statuts de span dans l'explorateur de traces.
- [Modèles d'incident et d'alerte](/docs/monitor/incident-alert-templating): Écrire des titres et des descriptions d'alerte utiles.
:::
