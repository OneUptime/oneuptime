# Vue d'ensemble du RUM

La surveillance des utilisateurs réels (RUM) montre ce que vivent les vrais utilisateurs de vos applications web et mobiles : chargements de page, requêtes, erreurs et Core Web Vitals, signalés par l'application elle-même plutôt que par une sonde. OneUptime range cette télémétrie dans une application RUM que vous pouvez représenter en graphiques, explorer et surveiller par des alertes.

:::cards
- [Fonctionnement](#fonctionnement): Un seul pipeline OpenTelemetry, classé comme RUM à l'arrivée.
- [Comment OneUptime reconnaît le RUM](#comment-oneuptime-reconnaît-le-rum): Les attributs de ressource qui en décident.
- [Ce que vous obtenez](#ce-que-vous-obtenez): La vue d'ensemble, les vitals, les explorateurs et les relectures.
- [Bien démarrer](#bien-démarrer): De la clé d'ingestion à votre premier chargement de page.
:::

## Fonctionnement

Le RUM utilise le même pipeline OpenTelemetry que le reste de OneUptime. Il n'y a ni agent RUM ni format de transport propre : vous pointez un SDK OpenTelemetry pour navigateur ou mobile vers OneUptime, et la télémétrie est classée comme RUM à son arrivée.

```mermaid title="De votre application à une application RUM"
flowchart TB
    subgraph apps["Vos applications"]
        direction LR
        web["Application web"]
        mobile["Application mobile"]
    end
    apps -->|"OpenTelemetry (OTLP)"| ingest["OneUptime"]
    ingest -->|"browser.* ou device.*"| rum["Application RUM"]
    ingest -->|"ni l'un ni l'autre"| service["Service backend"]
```

- **Une application par app.** Son identité est le `service.name` que votre SDK signale, et OneUptime crée l'application à son premier lot de télémétrie.
- **Jamais comptée deux fois.** La télémétrie client n'appartient qu'à son application RUM ; elle n'apparaît pas aussi comme service backend.
- **La relecture de session est une couche séparée et facultative.** Elle a son propre extrait de code et ses propres réglages de confidentialité : voir [Relecture de session](/docs/telemetry/session-replay). Sur OneUptime Cloud, elle et l'[Analyse produit](/docs/rum/product-analytics) demandent le forfait Growth.

## Où la trouver

Ouvrez **Produits → Ressources → Surveillance des utilisateurs réels**. **Toutes les applications** liste vos applications avec leur **Type de client**, leur **Statut** et **Dernière fois vu**. Deux autres sections du menu latéral sont repliées au départ :

- **Paramètres** : **Règles de propriétaire**, **Règles d'étiquettes** et l'interrupteur **Relecture de session** de tout le projet.
- **Avancé** : **Archivé**, les applications que vous avez archivées.

Le menu latéral d'une application regroupe ses pages ainsi. Seules **Basique** et **Observabilité** sont ouvertes au départ. Toutes les autres sections sont repliées au départ, et une section s'ouvre d'elle-même dès que vous êtes sur l'une de ses pages :

| Section | Pages |
| --- | --- |
| **Basique** | **Vue d'ensemble**, **Recommandations**, **Documentation** |
| **Observabilité** | **Métriques**, **Journaux**, **Traces**, **Clients** |
| **Analyse produit** | **Utilisateurs**, **Sessions**, **Événements**, **Entonnoirs**, **Rétention des utilisateurs**, **Parcours utilisateur**, **Paramètres d'analyse** |
| **Relecture de session** | **Relecture de session**, **Utilisateurs des relectures**, **Santé**, **Politique de relecture**, **Signaux de frustration**, **Journal d'accès aux relectures**, **Documentation** |
| **Développeurs** | **Terraform**, **Crossplane**, **API**, **CLI**, **Assistants IA** |
| **Avancé** | **Paramètres**, **Journaux d'audit**, **Supprimer l'application** |

## Comment OneUptime reconnaît le RUM

La plupart des questions du type « mon application n'apparaît pas » se terminent ici. Tout ce qu'envoie une clé **Navigateur** est du RUM navigateur, et tout ce qu'envoie une clé **Mobile** est du RUM mobile, quoi que dise sa ressource. Avec toute autre clé, OneUptime décide, pour chaque lot de télémétrie à son arrivée, à partir de ses **attributs de ressource** :

1. Un lot dont la ressource porte `browser.platform`, `browser.language` ou un `browser.brands` non vide est du RUM **navigateur**.
2. Sinon, un lot avec `iot.fleet.name` vient d'un appareil de cette [flotte IoT](/docs/telemetry/iot-devices), et non d'une application mobile, quels que soient ses autres attributs.
3. Sinon, un lot avec `device.id` ou `device.model.identifier` est du RUM **mobile**.
4. Sinon, un lot avec `device.manufacturer` et sans identité d'hôte (`host.name`, `host.id` ou `k8s.node.name`) est aussi du RUM **mobile**.
5. Tout le reste est un service backend.

Les SDK backend ne définissent jamais `browser.*`, `device.id` ni `device.model.identifier` : ce sont donc des signaux nets. `device.manufacturer` est l'exception : l'inventaire d'un hôte s'en sert aussi pour indiquer le fabricant d'une machine, il ne compte donc que sur une ressource sans identité d'hôte. Voir [Attributs d'inventaire](/docs/telemetry/host-otel-collector#attributs-dinventaire-ip-mac-numéro-de-série-fabricant-modèle-firmware).

| Attribut | Requis | Effet |
| --- | --- | --- |
| `service.name` | **Oui** | L'identité de l'application, par exemple `storefront-web`. Sans lui, aucune application RUM n'est créée. |
| `browser.platform`, `browser.language`, `browser.brands` | L'un d'eux, sur le web | Marque le lot comme RUM navigateur. `browser.platform` remplit aussi la page **Clients**. |
| `device.id`, `device.model.identifier` | L'un d'eux, sur mobile | Marque le lot comme RUM mobile. `device.model.identifier` remplit aussi la page **Clients**. |
| `device.manufacturer` | Non | Marque le lot comme RUM mobile seulement si la ressource ne porte aucune identité d'hôte. |
| `telemetry.sdk.language` | Non | Affiché dans la vue d'ensemble, par exemple `webjs` ou `swift`. |
| `telemetry.sdk.version` | Non | Affiché comme version du SDK ; `oneuptime.agent.version` est lu en son absence. |
| `oneuptime.label.<name>` | Non | Ajoute l'étiquette de projet `<name>:<value>` à l'application. |

OneUptime retrouve l'application par son `service.name`, sans tenir compte de la casse, et la crée si le projet n'en a pas. Un nouveau `service.name` démarre une nouvelle application : gardez-le donc stable et distinguez les environnements par une étiquette plutôt que par un nouveau nom. [Gérer les applications](/docs/rum/applications) couvre les noms, les étiquettes, les propriétaires et la rétention.

> [!IMPORTANT]
> Le SDK OpenTelemetry pour navigateur n'ajoute aucun attribut `browser.*` tant que vous n'ajoutez pas le détecteur de ressources du navigateur ou ne les définissez pas vous-même. Envoyée avec une clé Navigateur, la télémétrie reste une application RUM, mais sa page **Clients** ne liste aucune plateforme ; avec toute autre clé et seulement `service.name`, elle devient un service backend, pas une application RUM. [Configuration navigateur](/docs/rum/browser-setup) montre les deux façons de faire.

## Ce que vous obtenez

| Où | Ce qui s'affiche |
| --- | --- |
| **Vue d'ensemble** | Les tuiles d'une application web pour **Chargements de page**, **Temps de chargement de la page (p95)**, **Événements**, **Taux d'erreur**, **Durée des événements (p95)**, **Exceptions**, **Clients** et **Sessions enregistrées**, ou celles d'une application mobile pour **Sessions**, **Sessions sans plantage** avec ses installations sans plantage, **Plantages**, **ANR**, **Démarrages de l'application**, **Démarrage à froid (p95)**, **Images figées** et **Taux d'erreur**, et des graphiques de tendance sur la période choisie. |
| **Core Web Vitals** | Une carte de la vue d'ensemble d'une application web avec LCP, INP, CLS, FCP et TTFB, chacun évalué selon les seuils de Google, et l'INP de chaque route d'une application monopage. Voir [Core Web Vitals](/docs/rum/web-vitals) et [Applications monopages](/docs/rum/web-vitals#applications-monopages). |
| **Métriques**, **Journaux**, **Traces** | Les explorateurs de télémétrie, limités à cette application. |
| **Clients** | Les plateformes de navigateur et les modèles d'appareil sur lesquels l'application a été utilisée : une courte liste par plateforme, jamais une ligne par utilisateur. |
| **Analyse produit** | Utilisateurs actifs, nouveaux, récurrents et inactifs et sessions par appareil, navigateur, pays et page, comptés à partir des sessions enregistrées, et les événements que votre app envoie, en tendances, entonnoirs et rétention : voir [Analyse produit](/docs/rum/product-analytics). |
| **Relecture de session** | Des enregistrements de vraies sessions, à côté de leurs erreurs, traces et journaux : voir [Relecture de session](/docs/telemetry/session-replay). |
| **Recommandations** | Des moniteurs prêts à l'emploi adaptés à l'application : Core Web Vitals dégradés et exceptions du navigateur pour une application web ; plantages, ANR, démarrages à froid lents, images figées et application qui cesse d'envoyer des données pour une application mobile ; requêtes en échec pour les deux ; et, dès qu'elle enregistre, budgets de relecture de session. |

Les chiffres viennent des spans que votre instrumentation envoie. **Chargements de page** compte le span `documentLoad` que l'instrumentation de chargement de page enregistre à chaque chargement complet : un changement de route dans une application monopage n'est donc pas un chargement de page. Les tuiles d'une application mobile comptent ce qu'[OpenTelemetry Android](/docs/rum/android-setup) envoie de lui-même : ses sessions, ses plantages, ses ANR, ses démarrages et ses images lentes et figées.

Une application affiche **Reçoit des données** tant que la télémétrie arrive, et **Aucun trafic récent** après 15 minutes sans télémétrie, ce qui est normal tant que personne n'utilise l'application. Une application ajoutée à la main affiche **En attente de données** jusqu'à l'arrivée de ses premières données. Le temps pendant lequel OneUptime lui-même était arrêté ou rattrapait sa file d'ingestion ne compte pas dans ces 15 minutes.

## Bien démarrer

:::steps
### Créer une clé d'ingestion

Ouvrez **Paramètres du projet → Télémétrie & APM → Clés d'ingestion** et cliquez sur **Créer une clé d'ingestion**. Une application web a besoin d'une clé **Navigateur**, qui ne fonctionne que depuis les origines que vous listez. Une application mobile a besoin d'une clé **Mobile**, épinglée au `service.name` de l'application : elle est livrée dans l'application, elle ne peut donc envoyer que les traces, les journaux, les métriques et les relectures de session de cette application.

### Instrumenter votre application

Suivez [Configuration navigateur](/docs/rum/browser-setup) pour une application web, ou [Configuration mobile](/docs/rum/mobile-setup) pour Android, iOS, React Native et les autres plateformes.

### Ouvrir une page

Chargez une page de votre site ou lancez votre application. L'application apparaît sous **Produits → Ressources → Surveillance des utilisateurs réels** dès son premier lot de télémétrie, nommée d'après son `service.name`. Inutile de la créer avant.

### Ajouter les vitals et les relectures

Une fois les bases reçues, envoyez les [Core Web Vitals](/docs/rum/web-vitals) et ajoutez la [Relecture de session](/docs/telemetry/session-replay). Les deux sont facultatifs.
:::

Si rien n'apparaît, [Dépannage RUM](/docs/rum/troubleshooting) passe en revue les causes dans l'ordre où elles surviennent d'habitude.

## Prochaines étapes

:::cards
- [Configuration navigateur](/docs/rum/browser-setup): Instrumenter une application web avec le SDK OpenTelemetry pour navigateur.
- [Configuration mobile](/docs/rum/mobile-setup): Android, iOS, React Native et tout autre SDK OpenTelemetry.
- [Core Web Vitals](/docs/rum/web-vitals): Envoyer LCP, INP, CLS, FCP et TTFB, et lire l'INP route par route.
- [Relecture de session](/docs/telemetry/session-replay): Voir ce que l'utilisateur a vu, à côté de ses erreurs et de ses traces.
:::
