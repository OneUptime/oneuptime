# Interroger les métriques avec PromQL

PromQL est le langage de requête de Prometheus, celui que connaissent déjà la plupart des gens qui représentent des métriques en graphiques. OneUptime s'en sert pour lire les métriques de votre projet : dans l'onglet **PromQL** de la page Métriques, et via une API compatible Prometheus vers laquelle Grafana, ou tout outil doté d'une source de données Prometheus, peut pointer.

:::cards
- [Écrire une requête](#écrire-une-requête): Exécuter du PromQL sur la page Métriques et voir un graphique ou un tableau.
- [Comment les métriques sont nommées](#comment-les-métriques-sont-nommées): Comment les noms et les attributs OpenTelemetry se lisent en PromQL.
- [Connecter Grafana](#connecter-grafana): Ajouter OneUptime comme source de données Prometheus.
- [Limites](#limites): Ce qu'une requête peut lire, et pendant combien de temps.
:::

## Fonctionnement

L'onglet PromQL et Grafana interrogent la même API. OneUptime vérifie que l'appelant peut lire les métriques du projet, ne lit que les services qu'il peut lire, et évalue la requête comme le fait Prometheus.

```mermaid title="D'une requête PromQL à vos métriques, et retour"
flowchart TB
    T["L'onglet PromQL,<br/>Grafana ou curl"] --> A["/api/prometheus :<br/>vérifie qui demande"]
    A --> E["Évalue la requête<br/>comme le fait Prometheus"]
    E --> M["Lit les métriques du<br/>projet, des seuls services<br/>que l'appelant peut lire"]
    M --> R["Répond au format<br/>Prometheus"]
```

## Avant de commencer

- **Des métriques qui arrivent.** Envoyez-les avec [OpenTelemetry](/docs/telemetry/open-telemetry), ou depuis un agent comme le [Collecteur OpenTelemetry sur l'hôte](/docs/telemetry/host-otel-collector).
- **Un rôle qui peut lire les métriques.** Propriétaire du projet, Administrateur du projet, Membre du projet, Lecteur, Administrateur de la télémétrie, Membre de la télémétrie ou Lecteur de la télémétrie, ou un rôle personnalisé avec la permission Read Metrics. Un rôle limité à certains services ne lit que leurs métriques.
- **Pour Grafana ou un script : une clé API du projet** avec l'un de ces rôles ou la permission Read Metrics. Voir [Créer une clé API](/docs/api-reference/api-reference#créer-une-clé-api). Sur OneUptime Cloud, les clés API nécessitent l'offre **Growth**.

## Écrire une requête

:::steps
### Ouvrir PromQL

Ouvrez **Métriques** et cliquez sur l'onglet **PromQL**.

### Écrire la requête

Tapez-la dans l'éditeur, choisissez un exemple sous **Exemples**, ou commencez avec **Ajouter un nom de métrique**, qui liste les métriques de votre projet telles que PromQL les nomme.

### L'exécuter

Cliquez sur **Exécuter la requête**, ou appuyez sur Ctrl+Entrée (⌘+Entrée sur un Mac). **Graphique** trace la requête sur la plage de temps ; **Tableau** montre la valeur de chaque série à la fin de celle-ci.
:::

Quelques requêtes pour commencer :

```text title="PromQL"
# Requests per second, by service
sum by (job) (rate(http_requests_total[5m]))

# The 95th percentile of a latency histogram
histogram_quantile(0.95, sum by (le) (rate(http_server_request_duration_seconds_bucket[5m])))

# The five hosts using the most memory
topk(5, system_memory_usage)
```

Pour une requête qui ne s'exécute pas, l'éditeur montre ce qui n'a pas marché, et où : `rate(http_requests_total)`, par exemple, indique que la fonction a besoin d'une plage comme `[5m]`.

## Quand une requête ne trouve rien

Prometheus répond de la même façon à un nom de métrique mal écrit et à une heure calme : par rien. OneUptime dit lequel des deux c'est. La raison s'affiche sous la requête dans l'onglet **PromQL**, dans les paramètres d'un [widget de tableau de bord](/docs/dashboards/data-sources) et dans une [surveillance des métriques](/docs/monitor/metrics-monitor), ainsi que dans le widget lui-même, sous la ligne qui dit qu'il n'y a pas de données.

| Ce qui est écrit | Que faire |
| --- | --- |
| Aucune métrique ne s'appelle `http_requsts_total`. Vouliez-vous dire `http_requests_total` ? | Cliquez sur le nom proposé : il remplace le vôtre dans la requête. Si aucun n'est proposé, vérifiez que la métrique est bien envoyée. |
| `http_requests_total` n'a pas d'étiquette `staus_code`. Cette métrique a `status_code`, `method`. | Utilisez une étiquette que la métrique possède. Les plus proches de la vôtre viennent en premier. |
| `http_requests_total` a des données sur cette période, mais aucune avec `method="PUT"`. | Vérifiez la valeur : la métrique a bien l'étiquette, mais jamais avec cette valeur. |
| `http_requests_total` existe, mais n'a aucune donnée sur cette période. | Regardez une période plus longue, ou vérifiez ce qui envoie la métrique. |
| `rate()` a besoin d'au moins deux points de données dans son intervalle, et `http_requests_total` en a moins dans `[1m]`. Essayez `[5m]`. | Utilisez l'intervalle plus long. Sauf indication contraire, OpenTelemetry envoie une métrique une fois par minute : `[1m]` ne contient donc souvent qu'un seul point. |
| `histogram_quantile()` a besoin de l'étiquette `le`, et cette requête l'omet. | Gardez l'étiquette quand vous agrégez les buckets : `sum by (le) (...)`. |
| Les métriques et les étiquettes de cette requête existent, mais elle ne donne aucun résultat sur cette période. | Les noms sont justes. Regardez le reste de la requête : une comparaison comme `> 0.5` n'est peut-être vraie pour aucune série. |

- **Seul ce que vous pouvez lire est dit.** Une métrique d'un service que vous ne pouvez pas lire n'existe pas pour vous.
- **Un [tableau de bord public](/docs/dashboards/sharing) dit seulement qu'il n'y a pas de données.** Ses visiteurs n'apprennent pas quelles métriques et étiquettes a votre projet.
- **Grafana n'affiche pas la raison.** L'API répond à un résultat vide comme le fait Prometheus. Exécutez la requête dans l'onglet **PromQL** pour lire la raison.

## Comment les métriques sont nommées

OneUptime stocke les métriques à la manière d'OpenTelemetry. PromQL les lit avec les noms que leur donne la prise en charge d'OpenTelemetry intégrée à Prometheus, si bien qu'une requête écrite pour Prometheus fonctionne ici :

| Dans OneUptime | En PromQL |
| --- | --- |
| Une jauge `system.cpu.utilization`, en `1` | `system_cpu_utilization_ratio`, ou `system_cpu_utilization` |
| Une jauge `system.memory.usage`, en `By` | `system_memory_usage_bytes`, ou `system_memory_usage` |
| Un compteur `http.requests` | `http_requests_total`, ou `http_requests` |
| Un histogramme `http.server.request.duration`, en `s` | `http_server_request_duration_seconds_bucket` (avec `le`), `_count` et `_sum`, ou les mêmes sans `_seconds` |
| Un summary `rpc.latency` | `rpc_latency` (avec `quantile`), `_count` et `_sum` |
| Un attribut `http.route` | L'étiquette `http_route` |
| Un attribut de ressource `service.name` | L'étiquette `resource_service_name`, et `job` |
| Un attribut de ressource `service.instance.id` | L'étiquette `resource_service_instance_id`, et `instance` |

- **Les points et les tirets deviennent des tirets bas** dans les noms de métriques et d'étiquettes. Pour nommer une métrique ou une étiquette exactement comme elle est stockée, mettez son nom entre guillemets, comme le fait Prometheus 3 : `{"http.requests", "http.route"="/checkout"}`.
- **L'unité fait partie du nom**, comme l'écrivent Prometheus 3 et l'OpenTelemetry Collector : `s` ajoute `_seconds`, `By` `_bytes`, `By/s` `_bytes_per_second` et `%` `_percent` ; une jauge en `1` se termine par `_ratio` et un compteur par `_total`, et une unité entre accolades, comme `{request}`, n'ajoute rien. Le nom sans son unité trouve aussi la métrique, et **Ajouter un nom de métrique** liste chaque métrique avec elle.
- **Les compteurs delta sont additionnés** depuis le début de la plage de temps de la requête, si bien que `rate()` et `increase()` les lisent comme n'importe quel autre compteur.
- **Les histogrammes exponentiels** ont `_count` et `_sum`, mais pas de buckets.
- **Une série s'arrête là où elle est marquée comme obsolète**, comme dans Prometheus. Quand le récepteur Prometheus d'un collecteur envoie un marqueur d'obsolescence, parce qu'une collecte a échoué ou que la série a disparu, un sélecteur ne trouve plus rien de la série à partir de ce moment, jusqu'à son échantillon suivant. Sa dernière valeur ne reste pas valable pendant les cinq minutes sur lesquelles un sélecteur remonte. Les plages, `rate()` et les fonctions `_over_time` ne lisent que les échantillons.

## Connecter Grafana

:::steps
### Créer une clé API

Dans OneUptime, ouvrez **Paramètres du projet → Avancé → Clés API** et cliquez sur **Créer : Clé API**. Donnez à la clé un rôle qui peut lire la télémétrie, ou la permission Read Metrics.

### Ajouter une source de données Prometheus

Dans Grafana, ouvrez **Connections → Data sources → Add data source** et choisissez **Prometheus**.

### Saisir l'URL du serveur

Réglez **Prometheus server URL** sur votre adresse OneUptime suivie de `/api/prometheus`. Sur OneUptime Cloud, c'est `https://oneuptime.com/api/prometheus`. L'onglet **PromQL** affiche l'adresse de votre propre serveur, avec un bouton pour la copier.

### Envoyer la clé API

Sous **HTTP headers**, ajoutez l'en-tête `Authorization` avec la valeur `Bearer` suivie d'un espace et de votre clé API. L'authentification basique fonctionne aussi : n'importe quel nom d'utilisateur, avec la clé API comme mot de passe.

### Définir l'intervalle de collecte

Sous **Interval behavior**, réglez **Scrape interval** sur la fréquence d'envoi de vos métriques : `60s` pour les SDK d'OpenTelemetry, sauf si vous leur avez indiqué autre chose. Grafana suppose 15 secondes : `$__rate_interval` y dure alors une minute, et `rate()` trouve trop peu de points d'une métrique envoyée une fois par minute.

### Enregistrer et tester

Cliquez sur **Save & test**. Grafana exécute une requête et indique que la source de données fonctionne.
:::

Tout autre client Prometheus fonctionne de la même façon. Avec curl :

```bash title="Interroger l'API Prometheus de OneUptime"
curl -H "Authorization: Bearer $ONEUPTIME_API_KEY" \
  "https://oneuptime.com/api/prometheus/api/v1/query?query=up"
```

## L'API

L'API répond aux routes de l'API HTTP de Prometheus, en `GET` ou en `POST`, sous `/api/prometheus` :

| Route | Ce qu'elle renvoie |
| --- | --- |
| `/api/v1/query` | Une requête à un instant donné (`time`, maintenant par défaut). |
| `/api/v1/query_range` | Une requête à chaque `step` de `start` à `end`. |
| `/api/v1/series` | Les séries que `match[]` sélectionne. |
| `/api/v1/labels` | Les noms d'étiquettes, des séries que `match[]` sélectionne ou de toutes les métriques. |
| `/api/v1/label/<name>/values` | Les valeurs d'une étiquette. `__name__` liste les noms de métriques. |
| `/api/v1/metadata` | Le type, l'aide et l'unité de chaque métrique. |

Les instants s'écrivent en secondes Unix ou en RFC 3339, les durées en secondes ou sous forme de durée comme `15s`, et les réponses sont au format de Prometheus. `/api/v1/status/buildinfo` répond comme un serveur Prometheus 3 ; les règles et les alertes sont vides, car OneUptime alerte avec des [moniteurs](/docs/monitor/metrics-monitor).

Les réponses sont conservées quelques secondes. Une requête dont l'instant est maintenant, ou dont la plage se termine maintenant, est calculée au plus une fois toutes les 15 secondes et partagée par tous ceux qui la posent et peuvent lire les mêmes services ; une plage de plus d'une heure est calculée au plus toutes les 30 secondes, de plus d'un jour toutes les 45, et d'une semaine ou plus toutes les 60. Ainsi, ceux qui regardent un tableau de bord partagent une même réponse, et son point le plus récent peut dater d'autant de secondes. Une requête sur un instant ou une plage antérieurs répond pour exactement l'instant qu'elle demande. Une requête servie par une réponse conservée compte dans les 12 000 appels par minute, mais pas dans les 1 200.

## Ce que couvre PromQL

- **Sélecteurs** avec tous les comparateurs (`=`, `!=`, `=~`, `!~`), plages, `offset`, `@` (avec `start()` et `end()`) et sous-requêtes.
- **Opérateurs** : arithmétique, comparaisons (avec `bool`), `and`, `or`, `unless`, et correspondance de vecteurs avec `on`, `ignoring`, `group_left` et `group_right`.
- **Agrégations** : `sum`, `avg`, `min`, `max`, `count`, `group`, `stddev`, `stdvar`, `topk`, `bottomk`, `quantile` et `count_values`, avec `by` ou `without`.
- **Fonctions** : `rate`, `irate`, `increase`, `delta`, `idelta`, `deriv`, `predict_linear`, `histogram_quantile`, toutes les fonctions `*_over_time`, `changes`, `resets`, `absent`, `label_replace`, `label_join`, `sort`, `clamp`, `round`, les fonctions mathématiques et de date, et plus encore.

Les fonctions d'histogrammes natifs de Prometheus, comme `histogram_count()`, ne sont pas disponibles : OneUptime stocke les histogrammes avec des buckets, que lisent `histogram_quantile()` et les séries `_count` et `_sum`.

## Limites

Chaque requête est bornée, pour qu'un tableau de bord aux nombreux panneaux ne puisse pas surcharger OneUptime :

| Limite | Valeur |
| --- | --- |
| Points dans une série d'une requête de plage | 11 000 |
| Échantillons qu'une requête peut lire et garder en mémoire | 5 000 000 |
| Points de métrique qu'un sélecteur peut lire | 1 000 000 |
| Métriques, étiquettes ou valeurs qu'une liste peut contenir | 10 000 |
| Points de métrique dont est tirée une liste d'étiquettes ou de valeurs, les plus récents d'abord | 10 000 000 ou 2 Go |
| Durée maximale d'une lecture | 30 secondes |
| Durée maximale de l'évaluation | 30 secondes |
| Jusqu'où un sélecteur remonte pour trouver le dernier échantillon d'une série | 5 minutes |
| Le pas d'une sous-requête, quand la requête l'omet | 1 minute |
| Appels qu'un projet peut envoyer chaque minute | 12 000 |
| Appels par minute qui ne sont pas servis par une réponse conservée | 1 200 |

## Dépannage

:::details Grafana indique que la source de données ne fonctionne pas
Vérifiez que l'URL se termine par `/api/prometheus`, et que l'en-tête `Authorization` contient `Bearer`, un espace et la clé API. Une clé sans rôle qui peut lire les métriques est refusée : donnez-lui-en un dans **Paramètres du projet → Avancé → Clés API**.
:::

:::details Une métrique de l'explorateur ne renvoie rien
Son nom PromQL a des tirets bas là où le nom stocké a des points, et un histogramme se lit via `_bucket`, `_count` ou `_sum`. **Ajouter un nom de métrique** dans l'onglet PromQL liste chaque nom tel que PromQL l'écrit.
:::

:::details "The query reads more than 1,000,000 metric points"
La requête demande plus qu'une lecture ne peut en contenir. Ajoutez des comparateurs d'étiquettes, raccourcissez la plage de temps, ou utilisez un pas plus grand.
:::

:::details "This project sent more queries this minute than OneUptime answers."
Les tableaux de bord, Grafana et les scripts du projet ont envoyé ensemble cette minute plus de 1 200 appels qui n'ont pas été servis par une réponse conservée, ou plus de 12 000 en tout. Les panneaux se rechargent à la minute suivante ; actualisez les tableaux de bord moins souvent pour rester en dessous.
:::

## Étapes suivantes

:::cards
- [Explorateur de métriques](/docs/telemetry/metrics-explorer): Représenter des métriques en graphique sans écrire de requête.
- [Surveillance des métriques](/docs/monitor/metrics-monitor): Être alerté sur une métrique ou une expression PromQL, avec un incident par série.
- [Sources de données externes](/docs/dashboards/data-sources): Représenter du PromQL sur vos tableaux de bord, sur les métriques de ce projet ou un Prometheus externe.
- [LogQL](/docs/telemetry/logql): Interroger les journaux avec LogQL, y compris depuis la source de données Loki de Grafana.
:::
