# Importer depuis Grafana et Datadog

Faites venir dans OneUptime un tableau de bord construit dans Grafana ou Datadog, ou les règles d'alerte écrites pour Prometheus, Grafana ou Datadog. Vous collez ou téléversez le fichier, vous voyez ce que devient chaque panneau et chaque règle, et ce n'est qu'ensuite que vous créez le tableau de bord ou les moniteurs.

:::cards
- [Importer un tableau de bord](#importer-un-tableau-de-bord): Le modèle JSON d'un tableau de bord Grafana, ou l'export d'un tableau de bord Datadog.
- [Importer des règles d'alerte](#importer-des-règles-dalerte): Fichiers de règles Prometheus, règles d'alerte Grafana et moniteurs Datadog.
- [Comment chaque élément est converti](#comment-chaque-élément-est-converti): Exactement, approximativement ou pas du tout, et pourquoi.
- [Convertir une requête avec OneUptime AI](#convertir-une-requête-avec-oneuptime-ai): Pour une requête qu'aucune règle ne convertit.
:::

## Comment se déroule un import

OneUptime lit le fichier dans votre navigateur et convertit chaque panneau, widget, variable et règle séparément. L'aperçu les liste tous avec ce que devient chacun. Rien n'est créé tant que vous ne choisissez pas de le créer, et c'est alors créé avec vos propres autorisations, comme le créent les formulaires de tableau de bord et de moniteur.

```mermaid title="D'un fichier à un tableau de bord ou à des moniteurs"
flowchart TB
    F["L'export d'un tableau<br/>de bord, ou des<br/>règles d'alerte"] --> R["Lu dans votre navigateur"]
    R --> P["L'aperçu : chaque<br/>élément et ce<br/>qu'il devient"]
    P --> A["OneUptime AI, si vous<br/>le demandez : une<br/>requête à la fois"]
    A --> P
    P --> C["Un tableau de bord, ou<br/>des moniteurs"]
```

## Avant de commencer

- Les widgets et moniteurs importés lisent les métriques et les journaux propres à ce projet. Envoyez-les avec OpenTelemetry ou le Datadog Agent, ou avec Prometheus remote write pour les métriques et l'API push de Loki pour les journaux : ils gardent les noms qu'ils y ont.
- Importer un tableau de bord demande un rôle qui peut créer des tableaux de bord, et importer des règles d'alerte un rôle qui peut créer des moniteurs.
- Un fichier peut faire jusqu'à 10 Mo, et jusqu'à 500 de ses panneaux ou règles sont lus.

## Importer un tableau de bord

:::steps
### Ouvrir l'import de tableau de bord

Ouvrez **Produits → Tableaux de bord**, puis **Plus d'options → Importer depuis Grafana ou Datadog**.

### Coller le tableau de bord

Dans Grafana, copiez le modèle JSON depuis les paramètres du tableau de bord. Dans Datadog, exportez le JSON du tableau de bord. Collez-le, ou choisissez **Téléverser un fichier**, puis choisissez **Aperçu**.

### Créer le tableau de bord

Vérifiez ce que devient chaque panneau et chaque variable, nommez le tableau de bord et choisissez **Créer un tableau de bord**. Le nouveau tableau de bord s'ouvre.
:::

Le PromQL de Grafana est gardé tel qu'il est écrit : OneUptime remplit `$__interval`, `$__rate_interval` et `$__range` comme le fait Grafana, et une variable sur All correspond à toutes les valeurs. À partir de la 19.1.0, `$__rate_interval` suit la fréquence d'envoi d'une métrique, qu'il faut indiquer à Grafana : il remonte d'au moins une minute pour une métrique envoyée toutes les 15 secondes, et d'au moins quatre minutes pour une métrique envoyée une fois par minute.

Une requête Datadog devient du PromQL sur les métriques que le Datadog Agent a envoyées : `avg:system.cpu.user{host:web-1}` lit `system_cpu_user{resource_host_name="web-1"}`, et `.as_count()` ramène un comptage que l'Agent a envoyé sous forme de taux au nombre compté dans chaque intervalle. Un widget Datadog qui liste des journaux devient un **Flux de journaux**, et une série temporelle qui les compte un **Graphique de journaux**, tous deux sur les journaux que le Datadog Agent a envoyés et filtrés par la recherche de Datadog.

## Importer des règles d'alerte

:::steps
### Ouvrir l'import d'alertes

Ouvrez **Produits → Moniteurs**, puis **Plus d'options → Importer des alertes**.

### Coller les règles

Collez un fichier de règles Prometheus ou une ressource PrometheusRule, l'export des règles d'alerte de Grafana, ou des moniteurs Datadog exportés en JSON, puis choisissez **Aperçu**.

### Créer les moniteurs

Décochez les règles dont vous ne voulez pas, choisissez sous **Quand une règle se déclenche** ce qu'ouvre une règle qui se déclenche, puis choisissez **Créer des moniteurs**.
:::

Chaque règle devient un moniteur Metrics avec une requête PromQL, la condition de la règle et sa fenêtre. Il ouvre une alerte, ou un incident, pour chaque série qui dépasse le seuil, et le résout quand la série se rétablit. Son titre et sa description viennent du résumé ou du message de la règle, avec les étiquettes de la série remplies. Dans une règle Grafana, `$__rate_interval` devient `240s`, ce qui suffit pour une métrique envoyée une fois par minute.

Un moniteur d'anomalies ou de prévisions de Datadog devient un moniteur Metrics avec la condition d'anomalie ou de prévision de OneUptime, et un moniteur de journaux de Datadog un moniteur Logs qui compte les journaux que sa recherche trouve.

## Comment chaque élément est converti

| Statut | Ce qu'il signifie |
| --- | --- |
| **Conversion exacte** | Il lit les mêmes données et les montre de la même façon. |
| **Conversion approximative** | Il est créé, et ses notes disent ce qui diffère. |
| **Sans conversion** | Rien n'est créé pour lui, et ses notes disent pourquoi. |

Les règles d'enregistrement, les règles d'alerte Prometheus et Grafana sur des journaux, les widgets Datadog qui lisent des traces ou des événements, les moniteurs de valeurs aberrantes et de changements de Datadog, et ses moniteurs de tout ce qui n'est ni une métrique ni un journal ne sont pas convertis.

## Convertir une requête avec OneUptime AI

Une requête qu'aucune règle ne convertit affiche **Convertir avec OneUptime AI**, qui demande que l'IA soit activée pour le projet. Seule cette requête, avec les noms des variables du tableau de bord, part vers le [fournisseur LLM](/docs/ai/llm-provider) de votre projet. Sa réponse est vérifiée comme n'importe quelle requête et vous est montrée : choisissez **Utiliser cette requête** pour l'utiliser. Rien n'est créé tant que vous ne créez pas le tableau de bord ou les moniteurs.

## Prochaines étapes

:::cards
- [Widgets de tableau de bord](/docs/dashboards/widgets): Changez ce que montre un widget importé.
- [Variables et filtres de tableau de bord](/docs/dashboards/variables): Les variables qu'un import a créées.
- [Surveillance des métriques](/docs/monitor/metrics-monitor): Les moniteurs qu'un import a créés.
- [PromQL](/docs/telemetry/promql): Le langage que lisent les widgets et moniteurs importés.
:::
