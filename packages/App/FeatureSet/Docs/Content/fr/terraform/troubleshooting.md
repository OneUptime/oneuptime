# Dépannage

Cherchez dans le tableau ci-dessous le message que Terraform a affiché, ou ce que vous avez vu se produire : chaque ligne mène à sa solution. Les sections qui suivent le tableau expliquent chaque erreur, regroupées selon leur origine.

:::cards
- [Trouver votre erreur](#trouver-votre-erreur): Chaque message et symptôme de cette page, avec sa solution.
- [Clés API, permissions et forfaits](#clés-api-permissions-et-forfaits): Quand OneUptime refuse la clé du fournisseur.
- [Des plans qui ne se stabilisent pas](#des-plans-qui-ne-se-stabilisent-pas): Des changements qui reviennent, et des ressources qui quittent l'état.
- [Se connecter à un OneUptime auto-hébergé](#se-connecter-à-un-oneuptime-auto-hébergé): L'adresse, les certificats et les proxys.
:::

## Trouver votre erreur

| Message ou symptôme | Que faire |
| --- | --- |
| `Missing API Key` | Donnez sa clé au fournisseur : voir [`Missing API Key` ou `Invalid API Key`](#missing-api-key-ou-invalid-api-key) |
| `Invalid API Key` | Vérifiez la clé, ou réinitialisez-la pour en obtenir une nouvelle : voir [`Missing API Key` ou `Invalid API Key`](#missing-api-key-ou-invalid-api-key) |
| `ProjectId required` | Utilisez une clé API du projet, pas une clé maîtresse : voir [`ProjectId required`](#projectid-required) |
| `You do not have permission to create monitors` | Donnez à la clé la permission que nomme le message : voir [Il manque une permission à la clé](#il-manque-une-permission-à-la-clé) |
| `API keys need the Growth plan` | Ramenez le projet au forfait Growth : voir [Paiement requis](#paiement-requis) |
| `402` pour une ressource ou un paramètre | Passez à un forfait supérieur, ou laissez le paramètre à sa valeur par défaut : voir [Paiement requis](#paiement-requis) |
| `This project has been blocked` | Demandez à un administrateur principal de débloquer le projet : voir [Un projet bloqué](#un-projet-bloqué) |
| `references records that are not in this project` | Utilisez l'ID d'un enregistrement de votre propre projet : voir [Des ID d'un autre projet](#des-id-dun-autre-projet) |
| `Not Found` ou `Ambiguous Match` venant d'une source de données | Corrigez les arguments de la recherche : voir [Des recherches qui ne trouvent rien ou en trouvent plusieurs](#des-recherches-qui-ne-trouvent-rien-ou-en-trouvent-plusieurs) |
| `and the project requires unique names` | Donnez-lui un nom qu'aucun autre de son type ne porte, renommez d'abord l'autre, ou importez l'enregistrement qui le porte : voir [Des noms qu'un autre enregistrement porte déjà](#des-noms-quun-autre-enregistrement-porte-déjà) |
| `There is already a team called` (une étiquette, une politique d'astreinte, un planning d'astreinte) | Donnez-lui un nom qu'aucun autre de son type ne porte, ou renommez d'abord l'autre : voir [Des noms qu'un autre enregistrement porte déjà](#des-noms-quun-autre-enregistrement-porte-déjà) |
| `with the same name already exists` | Donnez-lui un nom qu'aucun autre de son type ne porte, ou importez l'enregistrement qui le porte : voir [Des noms qu'un autre enregistrement porte déjà](#des-noms-quun-autre-enregistrement-porte-déjà) |
| `already exists` pour un domaine ou un nom d'hôte | Donnez-lui une valeur qu'aucun autre enregistrement ne porte, ou importez l'enregistrement qui la porte : voir [Des domaines et des identifiants qu'un autre enregistrement porte déjà](#des-domaines-et-des-identifiants-quun-autre-enregistrement-porte-déjà) |
| `Cannot import non-existent remote object` | Vérifiez l'ID et les permissions de la clé : voir [Importer des ressources](/docs/terraform/importing-resources#dépannage) |
| `Provider produced inconsistent result after apply` | Mettez à jour le fournisseur, ou écrivez la valeur comme OneUptime la garde : voir [Résultat incohérent après l'apply](#résultat-incohérent-après-lapply) |
| Un plan crée une ressource que vous n'avez pas ajoutée | La clé ne peut plus la lire, et OneUptime a répondu `404` : rendez à la clé son accès en lecture, puis importez la ressource avec `terraform import` : voir [Une ressource quitte l'état, et l'apply suivant la recrée](#une-ressource-quitte-létat-et-lapply-suivant-la-recrée) |
| Une `priority` ou un `order` change après l'apply | Donnez à chacun un numéro qu'aucun autre ne détient : voir [Une priorité ou un ordre qui bouge](#une-priorité-ou-un-ordre-qui-bouge) |
| `Invalid Configuration for Read-Only Attribute` | Retirez l'attribut de la configuration : voir [Attributs en lecture seule](#attributs-en-lecture-seule) |
| `has been renamed to` | Renommez le type de ressource, avec un bloc `moved` : voir [Un type de ressource renommé](#un-type-de-ressource-renommé) |
| Un moniteur créé avec Terraform n'affiche jamais ses vérifications | Mettez à jour OneUptime : voir [Moniteurs créés avant les ID d'étapes](#moniteurs-créés-avant-les-id-détapes) |
| `must contain at least 1 elements` | Omettez l'attribut au lieu de le laisser vide : voir [Valeurs vides](#valeurs-vides) |
| `Not an ID` | Faites référence à l'enregistrement au lieu de le nommer : voir [Un nom à la place d'un ID](#un-nom-à-la-place-dun-id) |
| Du JSON du tableau de bord dans un fichier `.tf` | Écrivez-le en HCL : voir [Le JSON du tableau de bord](#le-json-du-tableau-de-bord) |
| `no available releases match the given constraints` | Utilisez une plage de versions, pas une seule version exacte : voir [Une version jamais publiée](#une-version-jamais-publiée) |
| `checksum list has unexpected SHA-256 hash` | Utilisez une autre version du fournisseur : voir [Une version dont les sommes de contrôle ne correspondent pas](#une-version-dont-les-sommes-de-contrôle-ne-correspondent-pas) |
| `x509: certificate signed by unknown authority` | Faites confiance à votre autorité de certification : voir [Certificats](#certificats) |
| `invalid character '<' looking for beginning of value` | Pointez `oneuptime_url` vers votre OneUptime lui-même : voir [Une page web au lieu de l'API](#une-page-web-au-lieu-de-lapi) |
| `connection refused` ou `Client.Timeout exceeded` | Vérifiez l'adresse, le réseau et tout proxy : voir [Des connexions qui échouent](#des-connexions-qui-échouent) |

## Lire une erreur

Une erreur nomme l'étape qui a échoué, et son message dit d'où elle vient :

```mermaid title="D'où vient une erreur"
flowchart TB
    T["Votre configuration<br/>est vérifiée :<br/>Invalid Attribute Value"] --> P["Le fournisseur démarre :<br/>Missing API Key"]
    P --> N["La requête circule :<br/>failed to execute request"]
    N --> O["OneUptime répond :<br/>the OneUptime API<br/>returned status"]
```

- Une erreur qui survient avant toute requête, comme `Invalid Attribute Value`, concerne votre configuration : le fournisseur la vérifie avant de parler à OneUptime.
- `failed to execute request` signifie que la requête n'a jamais reçu de réponse : voir [Se connecter à un OneUptime auto-hébergé](#se-connecter-à-un-oneuptime-auto-hébergé).
- `the OneUptime API returned status` est la réponse de OneUptime : le statut et le message qui le suit disent ce que OneUptime a refusé.

Le fournisseur nomme ce qu'il faisait : `Unable to create monitor` et `Unable to update monitor` pour un changement, et `Unable to parse label response` quand il lit une ressource. Une lecture que OneUptime refuse est signalée avec le résumé `Parse Error`, mais le message qui suit est la réponse de OneUptime, pas un problème d'analyse.

## Clés API, permissions et forfaits

### `Missing API Key` ou `Invalid API Key`

`Missing API Key` arrête le fournisseur avant qu'il ne fasse la moindre requête : ni `api_key` dans le bloc du fournisseur, ni la variable d'environnement `ONEUPTIME_API_KEY` ne sont définies. Exportez la variable dans le shell où vous exécutez Terraform, ou passez la clé dans une variable marquée `sensitive`.

`Invalid API Key` est la réponse de OneUptime à une clé qu'il ne connaît pas : une clé mal tapée, expirée ou supprimée, ou une clé d'un autre OneUptime que celui vers lequel pointe `oneuptime_url`. Comparez-la à la façon dont la clé se termine sur sa page sous **Paramètres du projet → Avancé → Clés API**, ou réinitialisez-la là pour en obtenir une nouvelle.

### `ProjectId required`

Le fournisseur a besoin d'une clé API du projet qu'il gère : c'est de là que vient le projet. La clé API maîtresse d'un OneUptime auto-hébergé n'appartient à aucun projet, donc chaque création faite avec elle échoue sur `ProjectId required`. Créez une clé API du projet, comme dans [Créer une clé API de projet](/docs/terraform/quick-start#créer-une-clé-api-du-projet), et utilisez-la à la place.

### Il manque une permission à la clé

`You do not have permission to create monitors` et les messages du même genre arrivent avec le statut `422` : la clé n'a pas le droit de faire cela avec ce type d'enregistrement. Ils nomment les permissions qui le permettraient. Ouvrez la page de la clé sous **Paramètres du projet → Avancé → Clés API** et donnez-lui l'une d'elles, ou **Administrateur du projet**. Une importation n'a besoin que de la permission de lecture.

### Paiement requis

- **402 Payment Required à chaque requête** — `API keys need the Growth plan...` : sur OneUptime Cloud, le projet est en dessous de **Growth**, et les clés API d'un projet - celle du fournisseur comprise - cessent de fonctionner en dessous. Chaque appel du fournisseur est refusé, `terraform plan` compris, jusqu'à ce que le projet revienne sur Growth ; alors la même clé fonctionne de nouveau, sans rien à changer dans votre configuration. Passez au forfait supérieur dans **Paramètres du projet → Facturation et factures → Facturation**, ou gérez le projet dans le tableau de bord en attendant. Voir [Les clés API et SCIM en dessous de leur forfait](/docs/api-reference/api-reference#clés-api-et-scim-sous-leur-offre).
- **402 Payment Required** — vous avez atteint une limite de votre forfait OneUptime, ou la configuration active un paramètre que votre forfait n'inclut pas (une page de statut privée, des rapports par e-mail, un tableau de bord public, une liste d'adresses IP autorisées...), que `terraform apply` crée la ressource avec lui ou la modifie plus tard. Terraform affiche le message de OneUptime tel quel. Passez au forfait supérieur, ou réduisez la configuration.

Remettre un tel paramètre à sa valeur par défaut, c'est-à-dire désactiver la fonction, fonctionne avec tous les forfaits, si bien qu'une configuration qui désactive des fonctions payantes s'applique après la fin d'un essai ou le passage à un forfait inférieur.

Il en va de même pour les ressources que vend votre forfait et qu'un projet conserve après être passé à un forfait inférieur - fournisseurs SSO, connexions SCIM, clés API, plannings d'astreinte, et règles et résumés Slack et Microsoft Teams : en dessous du forfait (tant que le projet reste sur Growth, dont la propre clé API du fournisseur a besoin), celles que le projet a déjà peuvent toujours être lues (donc `terraform plan` et `import` fonctionnent), supprimées (donc les retirer de la configuration, ou `terraform destroy`, s'applique) et désactivées là où elles ont un attribut `is_enabled`. Les créer, les modifier ou les réactiver répond toujours 402.

D'autres ressources que vend votre forfait, comme les modèles, les champs personnalisés et les groupes de moniteurs, ont toujours besoin du forfait pour être lues, donc un plan qui les actualise répond 402 ; elles peuvent tout de même être supprimées, par exemple avec `terraform destroy -refresh=false`.

Les permissions d'une clé API ne sont pas supprimées une par une en dessous de Growth, puisque supprimer une permission de blocage donnerait plus d'accès à la clé : exécutez `terraform state rm` sur les ressources de permission, puis détruisez la clé, et ses permissions partent avec elle.

### Un projet bloqué

`This project has been blocked. Please contact your administrator.` arrive avec le statut `403` : un administrateur principal a bloqué le projet, et tant qu'il ne l'a pas débloqué, personne d'autre qu'un administrateur principal n'y agit, pas même les clés API du projet.

## Enregistrements et recherches

### Des ID d'un autre projet

Chaque ID qu'une ressource nomme - les étiquettes d'un moniteur, la page de statut d'un groupe de page de statut, le site d'un équipement réseau, les équipes d'une règle d'escalade - doit être un enregistrement du projet auquel appartient votre clé API. L'ID d'un enregistrement d'un autre projet, un ID qui n'existe pas et l'ID d'un enregistrement que la clé ne peut pas lire reçoivent tous la même réponse, qui nomme le champ et l'ID :

```text
This network device references records that are not in this project: Network Site "…". Please pick values from this project and try again.
```

Cela signifie généralement qu'un ID a été copié depuis la configuration ou l'état d'un autre projet, ou que l'enregistrement a été supprimé en dehors de Terraform. Faites référence à l'enregistrement par sa ressource ou une source de données de la même configuration (`oneuptime_label.critical.id`) plutôt que par un ID littéral, et appliquez de nouveau. Une personne nommée comme utilisateur doit être membre du projet.

### Des recherches qui ne trouvent rien ou en trouvent plusieurs

Une source de données trouve exactement un enregistrement, ou arrête le plan. `Not Found` indique qu'aucun enregistrement n'a l'`id`, ou qu'aucun ne correspond aux arguments que vous avez définis ; `Ambiguous Match` indique que plusieurs correspondent. Corrigez les arguments, définissez-en davantage pour réduire la recherche à un seul, ou cherchez l'enregistrement par son `id`. [Lire ce qui existe déjà](/docs/terraform/complete-guide#lire-ce-qui-existe-déjà) en donne les règles.

### Des noms qu'un autre enregistrement porte déjà

Les équipes, les étiquettes, les politiques d'astreinte et les plannings d'astreinte ont chacun un nom bien à eux dans un projet, quels que soient sa casse ou ses espaces, et beaucoup d'autres types aussi, comme les gravités d'incidents, les statuts de moniteur et les pages de statut. Une création, ou un renommage, vers un nom que porte déjà un autre enregistrement du même type reçoit la réponse `400`, par exemple `There is already an on-call policy called Primary in this project. Pick another name.` ou `Incident Severity with the same name already exists.` Les enregistrements qui partageaient déjà un nom le gardent, et les listes des équipes, des étiquettes, des politiques d'astreinte et des plannings d'astreinte du tableau de bord les signalent.

Un projet qui exige des noms uniques, comme le fait un nouveau projet, dans **Paramètres du projet → Basique → Projet → Noms uniques**, soumet à la même règle les moniteurs, les modèles, les clés d'API et la plupart des autres types que vous nommez : `Another monitor in this project is already called API Health Check, and the project requires unique names. Pick another name.` Les enregistrements qui partageaient un nom avant que le projet l'exige le gardent jusqu'à ce qu'ils soient renommés : cette carte les liste, et leurs propres listes les signalent.

Terraform effectue en parallèle les changements d'un même apply, si bien qu'une création ou un renommage vers un nom qu'une autre ressource abandonne dans le même apply, par un renommage ou une suppression, peut être refusé tant que celle-ci le porte encore. Le fournisseur redemande alors pendant 30 secondes au plus, si bien qu'une chaîne de renommages, comme A vers B pendant que B passe à C, aboutit en un seul apply, tout comme une ressource qui prend le nom d'une ressource que l'apply supprime. Un échange, A vers B et B vers A, ou toute chaîne de renommages qui finit là où elle a commencé, n'aboutit jamais, pas plus qu'un nom que porte un enregistrement hors de la configuration, comme une gravité que OneUptime a créée avec le projet : au bout de 30 secondes, l'apply échoue avec `The name was still taken after asking again for 30 seconds.` Donnez à la ressource un nom que personne ne porte, ou importez avec `terraform import` l'enregistrement qui porte le nom. Quand votre clé d'API peut lire cet enregistrement, l'erreur le nomme et donne la ligne à exécuter, par exemple `terraform import oneuptime_monitor.<name> <id>` : dans la ressource que l'apply créait, ou dans une ressource à part quand l'apply en renommait une. Pour un échange, renommez l'une d'elles vers un nom que personne ne porte, appliquez, puis faites le reste du changement.

Un enregistrement archivé garde son nom, et rien de ce qu'un apply fait aux enregistrements en service ne le libère. Une création ou un renommage vers ce nom échoue aussitôt, et le message dit où le désarchiver : désarchivez-le, ou choisissez un autre nom.

Avec un fournisseur plus ancien ou un OneUptime plus ancien, le premier refus fait échouer l'apply : appliquez de nouveau, ou ajoutez un `depends_on` de la ressource qui prend le nom vers celle qui l'abandonne.

### Des domaines et des identifiants qu'un autre enregistrement porte déjà

Le domaine d'une page de statut, d'un tableau de bord ou d'un formulaire, un domaine de projet et l'identifiant d'un hôte ou d'un cluster Kubernetes appartiennent aussi à un seul enregistrement chacun, quelle que soit leur casse. Une création, ou un changement, vers l'un d'eux que porte déjà un autre enregistrement reçoit la réponse `400`, comme `Status Page Domain with the same fullDomain already exists.`

Le fournisseur redemande ici aussi pendant 30 secondes au plus, si bien que déplacer un domaine d'une ressource vers une autre dans un même apply, qui supprime l'une et crée l'autre en parallèle, aboutit en un seul apply. Un échange de deux valeurs n'aboutit jamais, pas plus qu'une valeur que porte un enregistrement hors de la configuration : au bout de 30 secondes, l'apply échoue avec `The value was still taken after asking again for 30 seconds.` Donnez à la ressource une valeur que personne ne porte, ou importez avec `terraform import` l'enregistrement qui porte la valeur. Pour un échange, donnez à l'une d'elles une valeur temporaire, appliquez, puis faites le reste du changement.

Une valeur que seul un enregistrement archivé porte, comme le nom d'hôte d'un hôte archivé, échoue aussitôt, et le message dit quoi faire : désarchivez cet enregistrement, ou choisissez une autre valeur.

## Des plans qui ne se stabilisent pas

### Résultat incohérent après l'apply

`Provider produced inconsistent result after apply` signifie que le fournisseur a renvoyé d'autres valeurs que celles qu'il avait planifiées. Les anciens fournisseurs le faisaient avec des valeurs que le serveur calcule : les valeurs par défaut que le serveur ajoute dans `monitor_steps`, des horodatages que le serveur écrivait autrement, des valeurs enveloppées comme `probe_version`, et des attributs que le serveur tient à jour, comme le moment où un moniteur de requêtes entrantes a reçu son dernier battement. Ils lisaient aussi un nombre décimal comme null quand l'API l'envoyait sous forme de texte, si bien que chaque apply d'une règle de couleur de barre de page de statut échouait sur `uptime_percent_greater_than_or_equal_to`. Les fournisseurs actuels gèrent tout cela : les horodatages sont comparés comme des instants, les listes d'étiquettes sont des ensembles, les nombres sont relus tels que vous les avez écrits, et un attribut que vous n'avez pas défini garde sa valeur planifiée jusqu'à ce que la prochaine actualisation lise celle du serveur.

OneUptime garde aussi certaines valeurs dans une écriture qui lui est propre, comme un lien avec un `/` après son hôte. Les anciens fournisseurs prenaient cela aussi pour une autre valeur. Un fournisseur actuel garde une telle valeur dans l'état telle que votre configuration l'écrit, et ne planifie une modification que lorsque OneUptime en a une autre.

:::steps
1. Mettez à jour le fournisseur : gardez `version = "{{TERRAFORM_PROVIDER_VERSION}}"` dans l'exigence du fournisseur, et exécutez `terraform init -upgrade`.
2. Appliquez de nouveau. Une ressource que l'apply en échec a marquée comme tainted est remplacée une fois, et les plans sont vides ensuite. Pour garder plutôt la ressource telle quelle, retirez d'abord la marque par son adresse : `terraform untaint oneuptime_status_page_history_chart_bar_color.operational`.
:::

Si vous ne pouvez pas encore mettre à jour, écrivez la valeur comme OneUptime la garde. L'erreur la montre après `but now` :

| Ressource | Attribut | Au lieu de | Écrivez |
| --- | --- | --- | --- |
| `oneuptime_openstack_cloud` | `auth_url` | `"https://keystone.example.com:5000/v3"` | `"https://keystone.example.com:5000"` |
| `oneuptime_vcenter` | `vcenter_url` | `"https://vcsa.example.com/ui"` | `"https://vcsa.example.com"` |
| `oneuptime_status_page_domain`, `oneuptime_dashboard_domain`, `oneuptime_form_domain` | `subdomain` | `"@"` | `""` |
| `oneuptime_status_page_header_link`, `oneuptime_status_page_footer_link` | `link` | `"https://www.example.com"` | `"https://www.example.com/"` |
| `oneuptime_service` | `runbook_url`, `repository_url` | `"https://www.example.com"` | `"https://www.example.com/"` |
| `oneuptime_status_page_subscriber` | `subscriber_email` | `"Jane@Example.com"` | `"jane@example.com"` |
| `oneuptime_status_page_subscriber` | `subscriber_phone` | `"0044 20 7946 0958"` | `"+442079460958"` |
| `oneuptime_service_ai_note` | `note` | `<<-EOT ... EOT` | `chomp(<<-EOT ... EOT)` |

Tous les autres liens et adresses e-mail sont gardés de la même façon.

Si un fournisseur actuel échoue encore ainsi, signalez-le sur [github.com/OneUptime/oneuptime/issues](https://github.com/OneUptime/oneuptime/issues), avec la version du fournisseur, le type de ressource, le plus petit bloc `resource` qui échoue, et l'erreur entière. L'erreur nomme l'attribut dont la valeur a changé, ce qui est la chose la plus utile à envoyer.

### Une ressource quitte l'état, et l'apply suivant la recrée

Une lecture par ID répond `404` aussi bien pour un enregistrement qui n'existe pas que pour un enregistrement que la clé API ne peut pas lire : l'API ne dit rien d'un enregistrement qu'elle ne vous montre pas. Terraform prend un `404` lors de l'actualisation pour une ressource supprimée en dehors de Terraform. Il la retire de l'état, et le `terraform apply` suivant la recrée, à côté de celle qui est toujours là.

Cela arrive quand la clé qui gère une ressource ne peut plus la lire : sa permission de lecture a été limitée à des étiquettes que la ressource ne porte pas, ou aux ressources que possèdent ses équipes, ou un blocage lui retire la ressource - ou les étiquettes ou les propriétaires de la ressource ont changé.

**Avant de planifier :**

- Donnez à la clé, pour chaque type de ressource qu'elle gère, une permission de lecture qui atteint chaque ressource qu'elle gère : avec la portée **Tous**, ou limitée aux étiquettes que portent ces ressources. Les permissions de mise à jour et de suppression d'une clé n'atteignent que ce qu'elle peut lire.
- Lisez le plan avant de l'appliquer : une ressource prévue pour être créée que vous n'avez pas ajoutée est une ressource que la clé ne peut plus lire.

**Quand l'état a déjà perdu une ressource :** rendez à la clé son accès en lecture, puis [importez](/docs/terraform/importing-resources) la ressource au lieu d'appliquer, afin que Terraform adopte celle qui existe plutôt que d'en créer une seconde. Si une copie a déjà été créée, supprimez celle que vous ne voulez pas.

### Une priorité ou un ordre qui bouge

Chaque liste que vous ordonnez dans le tableau de bord garde le numéro que reçoit chaque ressource : les statuts de moniteur (`priority`), les états et gravités d'incidents et d'alertes, les champs personnalisés, les pipelines de journaux et les filtres de rejet (`sort_order`), les groupes et ressources des pages de statut, les règles d'escalade, les couches des plannings et les autres. Fixer un numéro place cette ressource et n'en déplace aucune autre, si bien qu'une configuration qui numérote une liste entière, comme `order = index(local.severities, each.key) + 1` sur un `for_each` de `local.severities`, s'applique exactement telle qu'écrite, dans quelque ordre qu'arrivent les écritures du provider, et le plan suivant est vide.

- Donnez à chaque ressource son propre numéro : deux au même numéro le gardent toutes les deux, côte à côte, dans un ordre que vous ne choisissez pas.
- Une ressource créée sans numéro va à la fin de sa liste. Un nouvel état d'incident ou d'alerte se place plutôt juste au-dessus de l'état résolu, et un nouveau statut de moniteur juste au-dessus du statut hors ligne.
- Supprimer une ressource laisse un trou dans les numéros, ce qui ne change rien : une liste suit ses numéros, pas un décompte.
- Faire glisser une ressource dans le tableau de bord de OneUptime renumérote toute sa liste depuis le haut, et le plan suivant le montre comme des changements. Ordonnez dans Terraform les ressources que gère Terraform.
- Les états intégrés gardent leur ordre : un changement qui mettrait deux d'entre eux au même numéro, ou hors de leur ordre, est refusé, avec la raison. Quand un apply déplace des états intégrés au-delà des anciens numéros des autres, l'une de ses écritures peut arriver la première et se heurter à ce refus ; relancez l'apply et il se termine.

### Attributs en lecture seule

`Invalid Configuration for Read-Only Attribute` arrête le plan quand une configuration définit un attribut que seul OneUptime écrit. Qui a créé un enregistrement, et qui l'a archivé, résolu ou pris en compte, est enregistré à partir de la requête : la personne connectée, et personne pour une requête faite avec une clé API, ce qui est la façon dont Terraform se connecte. Ainsi `created_by_user_id`, et tout autre attribut se terminant par `_by_user_id`, peut être lu depuis une ressource ou une source de données, mais pas défini. Il en va de même pour `archived_at` : définir `is_archived` enregistre le moment où la ressource a été archivée, et l'appliquer de nouveau sans changement conserve ce moment. Retirez l'attribut du bloc de ressource ; rien d'autre ne change dans la ressource.

### Un type de ressource renommé

`has been renamed to` avertit qu'un type de ressource porte un nouveau nom. Les types de ressource gardent désormais entiers des mots comme IoT et vCenter : `oneuptime_iot_fleet` et `oneuptime_vcenter`, là où les anciens fournisseurs les coupaient (`oneuptime_io_t_fleet`, `oneuptime_v_center`). Les anciens noms continuent de fonctionner comme alias obsolètes. Pour basculer sans rien remplacer, renommez la ressource dans votre configuration et indiquez à Terraform qu'elle a été déplacée :

```hcl
resource "oneuptime_iot_fleet" "factory" {
  name = "Factory floor"
}

moved {
  from = oneuptime_io_t_fleet.factory
  to   = oneuptime_iot_fleet.factory
}
```

`terraform plan` montre alors le déplacement et aucun autre changement. Déplacer entre types de ressource nécessite Terraform 1.8 ou ultérieur, ou OpenTofu 1.12 ou ultérieur ; avec une version plus ancienne, gardez l'ancien nom, qui continue de fonctionner. Les sources de données ont été renommées de la même façon : changez le nom, et rien d'autre.

### Moniteurs créés avant les ID d'étapes

Les ID à l'intérieur des étapes d'un moniteur - de chaque étape, critère, et modèle d'incident et d'alerte - sont attribués par le serveur. Les anciennes versions de OneUptime ne donnaient d'ID qu'aux critères, et un nouveau jeu à chaque écriture, si bien qu'un moniteur écrit par l'API, comme l'était chaque moniteur créé par le fournisseur, était enregistré avec une étape sans ID. Ses sondes le vérifiaient toujours et son statut changeait toujours, mais la page du moniteur ne trouvait pas ses vérifications, ses incidents ne pouvaient pas se résoudre d'eux-mêmes, et chaque `terraform apply` qui modifiait `monitor_steps` détachait les incidents ouverts de leurs critères.

Le OneUptime actuel donne à chacun d'eux un ID à la création, les conserve à chaque apply, et complète ceux qui manquent sur les moniteurs existants lors de la mise à jour. Rien ne change dans votre configuration : il n'y a toujours aucun ID à écrire. Un incident que l'ancien comportement a laissé ouvert se ferme au prochain rétablissement du moniteur, tant que le critère qui l'a ouvert est toujours là ; un incident dont un apply précédent a remplacé le critère doit être résolu une fois à la main.

## Configuration que le fournisseur refuse

### Valeurs vides

Le fournisseur refuse une liste, une map ou un texte vides dans `monitor_steps` et ses parties, comme `monitor_steps = []`, `request_headers = {}` ou `request_body = ""` :

```text
Attribute monitor_steps list must contain at least 1 elements, got: 0
```

Omettez plutôt l'attribut : un attribut absent n'est pas défini. [Étapes du moniteur](/docs/terraform/monitor-steps) indique ce que prend chaque partie.

### Un nom à la place d'un ID

Un attribut qui contient l'ID d'un autre enregistrement, comme `team_id` ou les `labels` d'un moniteur, prend l'ID de cet enregistrement : un UUID. Un nom ou un slug à cet endroit arrête le plan :

```text
"sre" is not the ID of a oneuptime_team: OneUptime IDs are UUIDs, such as 550e8400-e29b-41d4-a716-446655440000. Refer to the resource instead (oneuptime_team.<name>.id), or read the ID with the oneuptime_team data source.
```

Faites référence à la ressource de l'enregistrement, comme `team_id = oneuptime_team.sre.id`, ou lisez l'enregistrement avec une [source de données](/docs/terraform/complete-guide#lire-ce-qui-existe-déjà). Si l'attribut désigne une personne, indiquez son adresse e-mail dans l'attribut voisin, comme `user_email`.

### Le JSON du tableau de bord

Le JSON que le tableau de bord et l'API affichent pour une ressource est ce qu'envoie l'API, pas une configuration Terraform : dans Terraform, les noms d'attributs sont en snake_case, les valeurs s'écrivent autrement, et de nombreux champs appartiennent au serveur. Collé dans un fichier `.tf`, il ne fonctionne pas.

- Pour adopter la ressource, [importez-la](/docs/terraform/importing-resources) : la page **Terraform** du tableau de bord écrit la configuration pour vous.
- Pour en écrire une nouvelle, partez des [Exemples](/docs/terraform/examples).
- Pour les étapes d'un moniteur, écrivez l'attribut typé `monitor_steps` que décrit [Étapes du moniteur](/docs/terraform/monitor-steps) : retirez les enveloppes `{_type, value}`, écrivez les clés camelCase en snake_case, et omettez chaque `id`.

## Versions et registre

### Une version jamais publiée

`no available releases match the given constraints` signifie qu'aucune version publiée ne correspond à la contrainte de version. Toutes les versions de OneUptime ne publient pas de fournisseur : une version dont le fournisseur n'a pas changé n'en publie aucun, donc une contrainte qui nomme une seule version exacte peut nommer une version qui n'existe pas. Utilisez plutôt une plage :

```hcl
terraform {
  required_providers {
    oneuptime = {
      source  = "oneuptime/oneuptime"
      version = "{{TERRAFORM_PROVIDER_VERSION}}"
    }
  }
}
```

Sur un OneUptime auto-hébergé, plafonnez la plage à la version de votre OneUptime, comme le montre [Configuration auto-hébergée](/docs/terraform/self-hosted#choisir-la-version-du-fournisseur). [Utilisation du registre](/docs/terraform/registry#comment-les-versions-sont-numérotées) explique comment les versions sont numérotées.

### Une version dont les sommes de contrôle ne correspondent pas

`checksum list has unexpected SHA-256 hash` signifie que les fichiers que sert la publication de cette version ne sont pas ceux que le registre a lus quand la version a été publiée. Le registre garde les sommes de contrôle qu'il a lues alors, et `init` vérifie chaque téléchargement par rapport à elles. Les fichiers de 14.3.0, 16.0.0, 17.0.0, 17.1.0 et 17.2.0, et de certaines versions plus anciennes, de 11.x à 14.0.x, ont été construits et téléversés une seconde fois après que les registres les ont lus, donc `init` refuse ces versions sur toutes les plateformes, sous Terraform comme sous OpenTofu. Un fichier de verrouillage ne permet pas de passer outre : `init` compare la somme de contrôle du registre avec celle de la publication avant de lire le fichier de verrouillage.

Utilisez une autre version : 17.3.0 ou plus récente, ou 15.0.0. Une plage qui autorise une version plus récente la prend avec `terraform init -upgrade`. Quand une telle version est publiée de nouveau, c'est comme la version de correctif suivante, par exemple 17.2.1 pour 17.2.0, avec le même fournisseur, et une plage qui autorise ce correctif le prend.

Pour vérifier une version avant de l'utiliser, voir [Vérifier les sommes de contrôle d'une version](/docs/terraform/registry#vérifier-les-sommes-de-contrôle-dune-version).

## Se connecter à un OneUptime auto-hébergé

### Certificats

`x509: certificate signed by unknown authority` signifie que la machine qui exécute Terraform ne fait pas confiance au certificat que présente votre OneUptime, généralement un certificat d'une autorité de certification privée. Le fournisseur le vérifie auprès du magasin de confiance de cette machine. Ajoutez-y votre autorité de certification, sur chaque machine et chaque runner de CI qui exécute Terraform : voir [TLS et certificats](/docs/terraform/self-hosted#tls-et-certificats). Aucun paramètre ne permet de sauter la vérification.

### Une page web au lieu de l'API

`invalid character '<' looking for beginning of value` signifie qu'une page web a répondu là où le fournisseur attendait l'API : `oneuptime_url` a un chemin après l'hôte, comme `/dashboard`, ou un proxy devant OneUptime a répondu à la place. Définissez `oneuptime_url` avec l'adresse seule de votre OneUptime, comme `https://oneuptime.example.com` : le fournisseur ajoute `/api` lui-même.

### Des connexions qui échouent

`failed to execute request` avec `connection refused`, `no such host` ou `Client.Timeout exceeded` signifie qu'aucune réponse n'est revenue. Vérifiez que l'adresse et le port sont corrects et joignables depuis l'endroit où Terraform s'exécute, et définissez `HTTPS_PROXY` si la machine accède à internet par un proxy. Le fournisseur attend jusqu'à 60 secondes chaque réponse. Il retente une lecture ou une suppression jusqu'à trois fois quand aucune réponse n'arrive, ou que la réponse est `429`, `502`, `503` ou `504`, mais jamais une création ou une modification : après l'échec d'une création de cette façon, regardez dans le tableau de bord avant d'appliquer de nouveau, au cas où elle aurait été faite.

## Obtenir plus de détails

Le fournisseur écrit ses avertissements dans le journal de Terraform. Exécutez la commande avec `TF_LOG_PROVIDER=WARN` pour les voir, et avec `TF_LOG_PATH` pour les garder dans un fichier :

```bash
TF_LOG_PROVIDER=WARN TF_LOG_PATH=terraform.log terraform plan
```

`OneUptime rejected a column in the select; dropping it and retrying` nomme une colonne que OneUptime n'a pas voulu envoyer à la clé du fournisseur, généralement faute d'une permission. Cet attribut reste vide dans l'état, il peut donc apparaître comme un changement à chaque plan.

## Toujours bloqué ?

Ouvrez un ticket sur [github.com/OneUptime/oneuptime/issues](https://github.com/OneUptime/oneuptime/issues) avec la version du fournisseur (`terraform version` l'affiche après `init`), le bloc de ressource et l'erreur entière. Le fournisseur est généré à partir du code de OneUptime, ses tickets sont donc suivis dans le dépôt principal.

## Étapes suivantes

:::cards
- [Importer des ressources](/docs/terraform/importing-resources): Adoptez ce que vous avez créé dans le tableau de bord, et corrigez les erreurs d'importation.
- [Configuration auto-hébergée](/docs/terraform/self-hosted): L'adresse, la version et les certificats de votre propre OneUptime.
- [Guide complet](/docs/terraform/complete-guide): L'authentification, les sources de données, l'état et les mises à jour.
- [Étapes du moniteur](/docs/terraform/monitor-steps): Chaque attribut des vérifications d'un moniteur.
:::
