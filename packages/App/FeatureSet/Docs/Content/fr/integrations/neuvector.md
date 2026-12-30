# NeuVector

Recevez les alertes d'exécution de conteneurs et les rapports d'analyse CVE de [NeuVector](https://open-docs.neuvector.com/) (SUSE Security) dans les Événements de sécurité de OneUptime dès qu'ils se produisent, associez les constats aux clusters et nœuds Kubernetes que vous surveillez, et mettez en quarantaine les conteneurs compromis depuis les Playbooks de sécurité. Le webhook JSON de NeuVector pousse les événements en sortie sur HTTPS vers une connexion NeuVector avec HTTP Basic Auth : rien n'est donc interrogé et votre contrôleur n'a jamais besoin d'un accès Internet entrant, sauf si vous activez la mise en quarantaine de conteneurs.

:::cards
- [Configurer la connexion](#configurer-la-connexion): Créer une connexion NeuVector, configurer son webhook JSON et y attacher des Response Rules.
- [Ce qui est reçu](#ce-qui-est-reçu): Comment les menaces, incidents, violations, rapports CVE et constats de conformité NeuVector correspondent aux événements OCSF et au Risque des entités.
- [Mettre des conteneurs en quarantaine avec des playbooks](#mettre-des-conteneurs-en-quarantaine-avec-des-playbooks): Isoler les conteneurs et pods Kubernetes compromis avec approbation, Entités protégées et libération en un clic.
- [Dépannage](#dépannage): Ce que signifie chaque erreur et comment la corriger.
:::

## Fonctionnement

```mermaid title="D'un événement NeuVector à un dossier de sécurité et à la quarantaine"
flowchart TB
    nv["NeuVector envoie<br/>alerte ou rapport CVE"] --> rule["Response Rule appelle<br/>le webhook oneuptime"]
    rule --> ingest["POST vers OneUptime<br/>avec Basic Auth"]
    ingest --> event["Stocké en OCSF,<br/>lié au cluster"]
    event --> play["Ouvre un dossier ou<br/>met à jour le risque"]
```

Les Response Rules de NeuVector envoient les événements de sécurité correspondants et les rapports d'analyse CVE via un webhook JSON vers l'ingestion des Événements de sécurité de OneUptime (`/security-events/v1/ingest?connection=<id>&format=neuvector`). Comme les webhooks NeuVector s'authentifient par HTTP Basic Auth plutôt qu'avec des en-têtes personnalisés, OneUptime accepte le nom d'utilisateur `oneuptime` avec votre clé d'ingestion de télémétrie serveur comme mot de passe, ce qui garde le secret hors de l'URL.

- Les menaces à l'exécution, incidents, violations de politiques réseau et événements de contrôle d'admission refusés sont stockés comme événements [OCSF](https://schema.ocsf.io/) Detection Finding (classe `2004`) et ouvrent des dossiers à partir de la gravité **Ouvrir des dossiers à partir de** de la connexion.
- Les rapports d'analyse CVE (`Container.Scan.Report`, `Host.Scan.Report`, `Registry.Scan.Report`, `Platform.Scan.Report`) sont stockés comme événements Vulnerability Finding (classe `2002`). Ils n'ouvrent pas un dossier bruyant à chaque analyse ; ils ajoutent plutôt des points de risque une fois par type de rapport au **Risque des entités** du nœud concerné, afin que les CVE de haute gravité se combinent aux alertes d'exécution pour ouvrir un dossier lorsque le risque franchit votre seuil.
- Les violations de conformité sont stockées comme événements Compliance Finding (classe `2003`) et alimentent **Risque des entités** de la même façon.
- Les événements `Container.Quarantined` et `Container.Unquarantined` sont stockés comme événements Informational et n'ouvrent jamais de dossiers, ce qui évite les boucles de rétroaction lorsque OneUptime met un workload en quarantaine.

## Avant de commencer

- Dans OneUptime, le rôle Propriétaire du projet, Administrateur du projet ou Administrateur de la sécurité. Les rôles Membre de la sécurité et Lecteur de la sécurité voient les connexions, mais ne peuvent pas les modifier.
- NeuVector 5.x (rédigé pour NeuVector v5.7.0) avec accès à `Settings > Configuration > Webhooks` et `Policy > Response Rules`.
- Le HTTPS sortant du contrôleur NeuVector vers votre installation OneUptime.
- Pour mettre aussi des conteneurs en quarantaine depuis des playbooks : OneUptime doit pouvoir joindre l'API REST du contrôleur NeuVector (généralement sur le port `10443`) et disposer d'une clé API NeuVector (ou d'un compte utilisateur) autorisée à consulter et mettre en quarantaine les workloads.

## Configurer la connexion

:::steps
### Ajouter la connexion dans OneUptime

Ouvrez **Produits → Événements de sécurité → Connexions** (`/dashboard/{projectId}/security-events/connections`), cliquez sur **Ajouter une connexion**, choisissez **NeuVector**, puis cliquez sur **Suivant**. Pour recevoir uniquement les alertes et les rapports CVE, laissez vides tous les paramètres du contrôleur ; pour activer la mise en quarantaine de conteneurs, renseignez les paramètres du contrôleur ci-dessous.

### La tester avant d'enregistrer

Cliquez sur **Tester ces paramètres** sous **Tester avant d'enregistrer**. Sans URL du contrôleur renseignée, le test confirme le mode push uniquement sans effectuer de requêtes sortantes. Avec une URL du contrôleur renseignée, OneUptime vérifie la connectivité, la vérification TLS, l'authentification et l'accès en lecture aux workloads. Cliquez sur **Suivant**, donnez un **Nom** à la connexion à l'étape **Alertes**, choisissez **Ouvrir des dossiers à partir de**, puis enregistrez.

### Ajouter le webhook JSON dans NeuVector

Enregistrer la connexion ouvre **Envoyer les alertes** (que vous pouvez rouvrir depuis la ligne de la connexion). Choisissez une clé d'ingestion serveur, puis dans la console NeuVector ouvrez `Settings > Configuration > Webhooks`, cliquez sur `Add`, activez `Use Basic Auth`, et saisissez :

| Champ NeuVector | Valeur |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | Votre clé d'ingestion de télémétrie serveur OneUptime |

### Attacher des Response Rules

Ouvrez `Policy > Response Rules` et ajoutez des règles dont les `Actions` incluent `webhook` pointant vers `oneuptime` :

- Règle `Security Event` : correspond aux menaces à l'exécution, aux incidents de processus/fichiers/privilèges et aux violations de politiques réseau.
- Règle `CVE Report` (facultative) : transfère les rapports d'analyse de vulnérabilités des conteneurs, hôtes, registres et plateformes.

Dès qu'un événement correspondant se déclenche, **Envoyer les alertes** indique l'heure d'arrivée et mène directement à **Voir les alertes**.
:::

| Réglage | Ce qu'il faut saisir |
| --- | --- |
| **URL du contrôleur** | Uniquement pour mettre des conteneurs en quarantaine : adresse où OneUptime joint l'API REST du contrôleur NeuVector en `https` (généralement sur le port `10443`), par exemple `https://neuvector-controller.example.com:10443`. |
| **Nom d'utilisateur** | Sous **Plus de champs**, facultatif : uniquement pour une connexion avec un compte utilisateur NeuVector au lieu d'une clé API. Nécessite un rôle autorisé à mettre en quarantaine des workloads. |
| **Clé API** | Uniquement pour mettre des conteneurs en quarantaine : une clé API NeuVector au format `name:secret` autorisée à consulter et mettre en quarantaine les workloads. Recommandée par rapport au nom d'utilisateur et au mot de passe ; chiffrée au repos et jamais renvoyée par l'API. |
| **Mot de passe** | Sous **Plus de champs**, facultatif : le mot de passe du compte utilisateur NeuVector ci-dessus, si vous n'utilisez pas de clé API. Chiffré au repos et jamais renvoyé par l'API. |
| **Certificat de l'AC** | Sous **Plus de champs**, facultatif : le certificat de l'AC privée ou de votre cluster au format PEM lorsqu'elle a signé le certificat du contrôleur. OneUptime vérifie le certificat TLS du contrôleur par rapport à lui et ne saute jamais la vérification TLS. |

## Ce qui est reçu

Chaque événement NeuVector est stocké avec le fournisseur et le produit `NeuVector` et mappé vers OCSF :

| Charge utile NeuVector | Classe OCSF | Ouvre des dossiers | Alimente le Risque des entités |
| --- | --- | --- | --- |
| Menaces (`threat_id`, IPS/WAF/DLP) | Detection Finding (`2004`) | À partir de **Ouvrir des dossiers à partir de** | Oui |
| Incidents à l'exécution (processus, privilèges, fichier, tunnel, paquet) | Detection Finding (`2004`) | À partir de **Ouvrir des dossiers à partir de** | Oui |
| Violations de politiques réseau (`policy_action`) | Detection Finding (`2004`) | À partir de **Ouvrir des dossiers à partir de** | Oui |
| Admission Control (`Denied`, `Violation`) | Detection Finding (`2004`) | À partir de **Ouvrir des dossiers à partir de** | Oui |
| Rapports d'analyse CVE (`*.Scan.Report`) | Vulnerability Finding (`2002`) | Via le seuil du Risque des entités | Oui (une fois par type de rapport) |
| Violations de conformité (`Compliance.*.Violation`, CIS) | Compliance Finding (`2003`) | Via le seuil du Risque des entités | Oui (une fois par type de vérification) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding (`2004`, Informational) | Jamais | Non |
| `Exposure.Report` (si transféré via syslog JSON) | Network Activity (`4001`, Informational) | Jamais | Non |

Chaque événement se rattache à l'infrastructure que OneUptime surveille déjà :

- `host_name` renseigne **Hôte source** et **Hôte cible**, en liant directement vers **Hôtes**, **Nœuds Kubernetes** et **Risque des entités** dans OneUptime.
- `cluster_name` est stocké dans les observables et `k8s.cluster.name`, en liant vers votre **Cluster Kubernetes** et tout **Incident** qui l'affecte.
- Les workloads de conteneurs et de pods sont attachés en tant qu'entités **Conteneur** formatées en `<namespace>/<workload_name>` (ou `<workload_name>` pour les conteneurs autonomes), afin que les dossiers se regroupent par pod compromis plutôt que de fusionner des pods sans lien sur le même nœud.
- Les identifiants CVE critiques et élevés des rapports d'analyse sont stockés dans les attributs `neuvector.cve.*` et les observables afin que vous puissiez rechercher n'importe quelle CVE sur l'ensemble des clusters.

## Mettre des conteneurs en quarantaine avec des playbooks

Lorsque votre connexion NeuVector dispose d'une **URL du contrôleur** et d'identifiants configurés, les Playbooks de sécurité peuvent isoler et libérer les conteneurs compromis :

- **Mettre le conteneur en quarantaine dans NeuVector** — résout l'entité **Conteneur** du dossier dans NeuVector et appelle `PATCH /v1/workload/{id}` avec `{"config": {"quarantine": true}}`, bloquant tout trafic réseau entrant et sortant de ce pod. Comme il s'agit d'une action perturbatrice, elle attend une approbation par défaut.
- **Libérer le conteneur dans NeuVector** — lève la quarantaine (`{"config": {"quarantine": false}}`), également disponible comme action d'annulation **Libérer** en un clic directement sur l'exécution du playbook.

Comportements de sécurité importants :

- **Conteneurs et pods uniquement :** L'API REST de NeuVector met en quarantaine des workloads de conteneurs et de pods, pas des nœuds worker Kubernetes ni des hôtes Linux. Les alertes portant uniquement sur un hôte ne sont jamais envoyées en quarantaine NeuVector.
- **Résolution du conteneur de pod :** Dans Kubernetes, NeuVector n'accepte la quarantaine que sur le conteneur de pod (`share_ns_with` vide). Si un ID de conteneur désigne un conteneur applicatif enfant, OneUptime suit automatiquement `share_ns_with` pour mettre en quarantaine le conteneur de pod.
- **Protection contre l'ambiguïté :** Si un nom de conteneur nu sans espace de noms correspond à plusieurs pods en cours d'exécution dans différents espaces de noms, OneUptime refuse de deviner et fait échouer clairement l'étape plutôt que de mettre en quarantaine le mauvais pod.
- **Entités protégées :** Ajoutez les espaces de noms ou workloads critiques sous **Événements de sécurité → Entités protégées** avec le type **Conteneur** (par exemple `kube-system/*` ou `neuvector/*`) afin que les playbooks ne les mettent jamais en quarantaine.

## Dépannage

| Symptôme | Cause et correction |
| --- | --- |
| Le webhook renvoie HTTP `401` | Vérifiez que `Use Basic Auth` est activé dans NeuVector avec le nom d'utilisateur `oneuptime` et une clé d'ingestion de télémétrie serveur active comme mot de passe. |
| Le webhook renvoie HTTP `400` | Vérifiez que l'URL contient `?connection=<id>&format=neuvector` copié depuis **Envoyer les alertes**, et que le `Type` du webhook NeuVector est défini sur `JSON`. |
| Le test du contrôleur échoue avec une erreur de certificat non fiable | Les contrôleurs NeuVector utilisent couramment un certificat auto-signé ou d'une AC de cluster sur le port `10443`. Collez le certificat de l'AC signataire (PEM) sous **Plus de champs → Certificat de l'AC**. |
| La quarantaine renvoie HTTP `401` ou `403` | Confirmez que la **Clé API** est au format `name:secret`, n'a pas expiré et appartient à un rôle NeuVector autorisé à consulter et mettre en quarantaine les workloads. |
| La quarantaine signale que le workload ne peut pas être mis en quarantaine | Les pods en réseau hôte (`hostNetwork: true`) et les propres conteneurs système de NeuVector ont `cap_quarantine: false` dans NeuVector et ne peuvent pas être mis en quarantaine. |

:::details NeuVector envoie ses alertes, mais aucune n'est stockée
OneUptime stocke ce qu'envoie NeuVector dans la requête même qui l'apporte, que des workers d'arrière-plan tournent ou non : rien n'est stocké plus tard. Quand il ne peut pas stocker une alerte, il répond `503` avec `Retry-After`, et **Tester la connexion** montre une vérification **Security event storage** en échec. Sur une installation auto-hébergée, vérifiez que ClickHouse tourne et que l'application peut le joindre.
:::

## Étapes suivantes

:::cards
- [Événements de sécurité](/docs/telemetry/security-events): Rechercher, corréler et alerter sur ce qu'envoie NeuVector.
- [Dossiers de sécurité](/docs/telemetry/security-cases): Traiter les dossiers qu'ouvrent les détections de NeuVector, et mettre des conteneurs en quarantaine depuis des playbooks.
- [Présentation des intégrations](/docs/integrations/index): Les autres outils que vous pouvez connecter.
:::
