# Critères et statuts

Les critères d'un moniteur décident de ce que signifie chaque vérification : si le moniteur est disponible ou en panne, et si OneUptime déclare un incident ou crée une alerte. Les statuts sont la liste, propre à votre projet, de ce qu'un moniteur peut être, de **Opérationnel** à **Hors ligne**. Cette page explique les deux pour chaque type de moniteur ; la page de chaque type liste les filtres qu'il propose.

:::cards
- [Comment les critères décident](#comment-les-critères-décident): De haut en bas : la première correspondance agit, et la première qui change le statut le fixe.
- [Ce que contient un critère](#ce-que-contient-un-critère): Des filtres, une condition de correspondance, des actions et des paramètres.
- [Juger une fenêtre de vérifications](#juger-une-fenêtre-de-vérifications): Compter les vérifications échouées, repérer l'instabilité, lire un centile.
- [Modifier les critères d'un moniteur](#modifier-les-critères-dun-moniteur): Modifier, ajouter, réordonner et tester des critères.
- [Statuts de moniteur](#statuts-de-moniteur): Les statuts intégrés, et vos propres statuts.
:::

## Comment les critères décident

À chaque vérification d'un moniteur, ses critères jugent le résultat du haut de la liste vers le bas. Le premier critère dont les filtres correspondent décide de ce qui se passe : il déclare ses incidents, crée ses alertes et, s'il est réglé pour cela, change le statut du moniteur. Les critères en dessous ne sont examinés que s'il ne change aucun statut, et alors seulement pour le statut. Si aucun ne correspond, le moniteur passe à son **État du moniteur par défaut**. Il garde plutôt son état tant qu'un critère qui le ramène n'a pas encore correspondu : voir [Quand un critère se rétablit](#quand-un-critère-se-rétablit).

```mermaid title="Comment chaque vérification est jugée"
flowchart TB
    R["Le résultat<br/>d'une vérification"] --> C1{"Premier<br/>critère :<br/>ses filtres<br/>concordent ?"}
    C1 -->|"Oui"| A["Ce critère agit :<br/>il déclare ses incidents<br/>et crée ses alertes"]
    C1 -->|"Non"| C2{"Critère<br/>suivant :<br/>ses filtres<br/>concordent ?"}
    C2 -->|"Oui"| A
    C2 -->|"Aucun n'a<br/>correspondu"| D["Le moniteur<br/>passe à son<br/>état par<br/>défaut"]
    A --> Q{"Change-t-il<br/>le statut ?"}
    Q -->|"Oui"| S["Il fixe<br/>le statut"]
    Q -->|"Non"| N["Le premier critère<br/>en dessous qui correspond<br/>et change le statut<br/>le fixe, sinon le<br/>moniteur passe à son<br/>état par défaut"]
```

L'ordre fait partie de la règle. Un nouveau moniteur liste ses critères du pire au meilleur : hors ligne, puis un avertissement quand son type en a un (un certificat ou un domaine qui expire bientôt), puis en ligne. Un critère sain et large, comme **En ligne** réglé sur **Vrai**, correspond à presque toutes les vérifications ; il vient donc en dernier : placé au-dessus des autres, il correspondrait le premier à chaque fois et les autres n'agiraient jamais.

Un critère qui correspond sans changer de statut, comme un avertissement qui crée seulement une alerte, ne décide d'aucun statut. Son alerte s'ouvre et se résout comme celle de tout critère, et les critères en dessous qui changent le statut sont jugés pour le statut seul, dans leur ordre : le premier d'entre eux qui correspond fixe le statut, et n'ouvre rien à cette vérification. Si aucun d'eux ne correspond, le moniteur passe à son **État du moniteur par défaut**, comme quand aucun critère ne correspond. Un site de nouveau joignable mais lent est donc **Opérationnel**, avec son alerte ouverte, quel que soit le statut laissé par une vérification précédente. Pour un nouveau moniteur, c'est **Opérationnel** ; modifiez-le sous **Plus de champs**, sous les critères.

Un moniteur écrit via l'API ou Terraform peut avoir plusieurs étapes, chacune vérifiée et jugée selon ses propres critères. Il a le pire statut auquel mène la dernière vérification de l'une de ses étapes : une étape qui va bien n'en cache donc pas une qui est en panne. Dès que toutes les étapes vont bien, il revient à son **État du moniteur par défaut**.

> [!NOTE]
> Un critère qui correspondait en premier sans changer de statut laissait auparavant le moniteur dans le statut qu'il avait, tant qu'il continuait de correspondre : un commutateur surveillé par le pack d'alertes recommandé manquait une interrogation, revenait avec un port au-dessus de 80 % et restait **Hors ligne**, sa page de statut au rouge, tant que le port restait chargé. Désormais, seuls les critères qui changent le statut en décident. Un moniteur dont tous les critères changent le statut est jugé exactement comme avant. De même pour le critère qui déclare les incidents d'une vérification et crée ses alertes : sur un moniteur qui s'arrête à la première correspondance, c'est toujours le premier critère qui correspond.

> [!NOTE]
> Un moniteur qui ouvre un incident ou une alerte par hôte, conteneur, disque ou interface juge tous les critères à chaque vérification, de sorte que deux hôtes peuvent correspondre à deux critères différents en même temps. C'est le cas d'un moniteur dont la requête a un **Regrouper par**, comme un moniteur de métriques ou de journaux, ou d'un critère qui indique `*` pour chaque disque ou interface. C'est aussi le cas d'un moniteur de métriques qui surveille une expression PromQL : chaque série que renvoie l'expression est jugée à part. Un moniteur de requêtes entrantes qui regroupe les incidents par un champ de la charge utile s'arrête quand même à la première correspondance.
>
> Un tel moniteur a tout de même un seul statut, fixé par le premier critère qui correspond parmi ceux qui changent le statut. Un critère qui le ramène seulement à son **État du moniteur par défaut**, sans ouvrir d'incident ni d'alerte, attend les hôtes qui ont satisfait un critère fixant un autre statut : il correspond une fois que chacun d'eux le satisfait, quoi que fassent les autres hôtes. D'ici là, le moniteur conserve son statut, même quand aucun critère qui change le statut ne correspond, tandis que les incidents et les alertes de chaque hôte se résolvent toujours chacun de leur côté.
>
> Les critères qui vérifient la même chose sont des paliers d'une même vérification : ils lisent les mêmes valeurs, comme la même métrique, le même disque, la même interface ou la même table, et ne diffèrent que par leurs seuils, comme un palier critique au-dessus de 95 % et un palier d'avertissement au-dessus de 80 %. Un hôte dans les deux paliers reçoit un seul incident et une seule alerte, ceux du premier palier qui lui correspond, alors listez le palier le plus grave en premier ; les **Journaux de surveillance** de l'hôte indiquent à quel palier l'autre l'a laissé. Les critères qui vérifient des choses différentes ouvrent chacun le leur pour l'hôte : un CPU trop chaud et une mémoire pleine font deux alertes, tout comme un port saturé et un port qui enregistre des erreurs sur un équipement réseau. Ils n'en faisaient qu'une auparavant, le premier critère qui correspondait prenant l'hôte quoi qu'il vérifie, si bien que la seconde alerte ne s'ouvrait qu'une fois que la première cessait de correspondre.

## Ce que contient un critère

Ouvrez un critère : il a un nom et trois sections, chacune se repliant en un résumé d'une ligne.

| Partie | Ce qu'elle contient |
| --- | --- |
| **Nom des critères** | Le nom dans la liste des critères, et dans la cause racine de chaque incident et alerte que le critère ouvre. **Ajouter un critère** nomme un nouveau critère d'après ses filtres, et le nom les suit jusqu'à ce que vous en saisissiez un vous-même. |
| **Filtres** | Ce que la vérification doit montrer, sous forme d'un ou plusieurs filtres. Les moniteurs Kubernetes et de métriques les appellent **Règles d'alerte**. |
| **Actions** | Ce qui se passe quand les filtres correspondent : changer le statut, créer une alerte, déclarer un incident, ou toute combinaison. |
| **Paramètres** | **Activer ce critère**, une **Description** facultative, quand il se rétablit et quand il est jugé et, sur les moniteurs de requêtes entrantes, **Regrouper les incidents et alertes par un champ de la charge utile**. |

### Filtres

Un filtre lit une donnée de la vérification et la compare : un **Type de filtre** (ce qui est lu, comme **Code de statut de la réponse**), une **Condition de filtre** (comment comparer, comme **Supérieur à**) et une **Valeur**. Les moniteurs qui comparent des métriques, comme les moniteurs Kubernetes et de métriques, demandent plutôt une **Condition** et un **Seuil**. Chaque type de moniteur propose ses propres types de filtre, listés sur sa page, par exemple [Surveillance de site web](/docs/monitor/website-monitor#critères-de-surveillance).

À partir de deux filtres, la **Condition de correspondance** apparaît en dessous : **Tous** signifie que chaque filtre doit correspondre, **Au moins un** qu'un seul suffit. Quand un filtre indique `*` pour chaque disque ou interface, **Tous** correspond pour chacun de ceux où tous les filtres correspondent. Avec **Au moins un**, chaque filtre compte pour ce qu'il concerne : chaque interface en panne a son propre incident, un équipement qui perd des paquets n'en a qu'un, et chacun se résout séparément. Un nouveau critère commence sur **Tous**.

Les filtres qui mesurent chaque vérification, comme **En ligne**, **Code de statut de la réponse** et **Temps de réponse (en ms)**, proposent **Évaluer ce critère sur une période donnée**. Il juge une fenêtre de vérifications récentes au lieu de la dernière seule, et commence sur les 5 dernières minutes avec **Toutes les valeurs**, qui ne correspond qu'une fois que chaque vérification de la fenêtre a correspondu. La fenêtre peut durer jusqu'à 24 heures et compter les vérifications, comme l'explique [Juger une fenêtre de vérifications](#juger-une-fenêtre-de-vérifications). Voir [Évaluer sur une période](/docs/monitor/website-monitor#évaluer-sur-une-période).

Un moniteur peut avoir jusqu'à 500 critères, avec jusqu'à 1 000 filtres au total, et la valeur d'un filtre peut compter jusqu'à 10 000 caractères. Dans un moniteur à plusieurs étapes, cela vaut pour chaque étape. Répartissez un moniteur plus grand sur plusieurs.

### Actions

Chaque action est un interrupteur sous **Actions** :

| Interrupteur | Ce qu'il fait |
| --- | --- |
| **Lorsque les filtres correspondent, modifier le statut du moniteur.** | Fait passer le moniteur au statut choisi dans **Modifier le statut du moniteur en**. |
| **Lorsque les filtres correspondent, créer une alerte.** | Crée les alertes configurées sous **Créer une alerte**. Une alerte prévient votre équipe et n'apparaît jamais sur une page de statut. |
| **Lorsque les filtres correspondent, déclarer un incident.** | Déclare les incidents configurés sous **Créer un incident**. Vos pages de statut peuvent les afficher. |

Un incident ou une alerte demande un titre, une **Gravité** et, repliés, une description, des propriétaires, des libellés et des politiques d'astreinte. Les titres et les descriptions peuvent contenir des valeurs issues de la vérification, comme `{{monitorName}}` : voir [Modèles d'incident et d'alerte](/docs/monitor/incident-alert-templating). Pour alerter quelqu'un quand le critère correspond, choisissez une politique sous **Astreinte** : voir [Politiques d'astreinte](/docs/on-call/policies).

### Paramètres

**Activer ce critère** est activé pour tout nouveau critère. Désactivez-le pour garder un critère sans l'utiliser : il est ignoré à chaque vérification, ne change aucun statut, n'ouvre rien, et son en-tête affiche **Désactivé**.

**Regrouper les incidents et alertes par un champ de la charge utile** ouvre un incident par valeur trouvée dans une requête entrante, de sorte qu'une seule adresse de webhook peut garder plusieurs incidents ouverts. Voir [Activer le regroupement des incidents](/docs/monitor/incoming-request-monitor#activer-le-regroupement-dincidents).

**Se rétablir uniquement quand une condition propre est remplie** et **Évaluer ce critère uniquement certains jours et à certaines heures** sont désactivés pour un nouveau critère. Voir [Quand un critère se rétablit](#quand-un-critère-se-rétablit) et [Seulement certains jours et à certaines heures](#seulement-certains-jours-et-à-certaines-heures).

## Juger une fenêtre de vérifications

Avec **Évaluer ce critère sur une période donnée** coché, **Évaluer** indique comment les vérifications de la fenêtre sont jugées, et **Pour les dernières** la durée de la fenêtre, de 2 minutes à 24 heures. La condition du filtre lui-même, comme **En ligne** réglé sur **Faux**, indique ce que chaque vérification doit montrer.

| Évaluer | Correspond quand |
| --- | --- |
| **Toutes les valeurs** | Chaque vérification de la fenêtre a rempli la condition. |
| **Au moins une valeur** | Au moins une vérification de la fenêtre a rempli la condition. |
| **Moyenne**, **Somme**, **Valeur maximale**, **Valeur minimale** | Cette valeur, calculée sur les valeurs de la fenêtre, remplit la condition, comme un temps de réponse moyen supérieur à 300 ms. |
| **Centile** | Le centile choisi sous **Centile**, de p50 à p99, remplit la condition : p95 au-dessus de 300 ms signifie que les 5 % de vérifications les plus lentes dépassent 300 ms. |
| **Comptage** | Le nombre de vérifications qui ont rempli la condition se compare comme réglé sous **Vérifications correspondantes** : **Supérieur à** 30, par exemple. |
| **Pourcentage** | Leur part des vérifications de la fenêtre se compare comme réglé sous **Part des vérifications correspondantes** : **Supérieur à** 10 %, par exemple. |
| **Changements d'état** | Le nombre de fois où les vérifications sont passées de remplir la condition à ne pas la remplir, ou l'inverse, se compare comme réglé sous **Nombre de changements**. Un appareil qui tombe puis revient change deux fois. |
| **Vérification précédente** | Cette vérification, comparée à la vérification précédente de la même sonde : un temps de réponse supérieur de plus de 50 % à celle-ci, par exemple, ou un site en panne maintenant qui ne l'était pas avant. Voir [Comparer une vérification à la précédente](#comparer-une-vérification-à-la-précédente). |

Une phrase sous les réglages de la fenêtre relit le filtre tel qu'il est réglé : « Vérifier si "En ligne" est faux sur plus de 30 vérifications de la dernière période de 8 heures ».

- **Chaque sonde à part.** **Comptage**, **Pourcentage** et **Changements d'état** comptent les vérifications de la sonde qui a fait la vérification : un moniteur vérifié depuis trois sondes ne compte pas trois fois plus vite, et ses sondes doivent ensuite être d'accord comme pour tout critère.
- **Une fenêtre pas encore pleine.** Tant que les vérifications ne remontent pas jusqu'au début de la fenêtre, un moniteur qui vient de démarrer a moins de vérifications qu'il n'en aura. **Comptage** et **Changements d'état** correspondent tôt lorsqu'ils dépassent déjà **Supérieur à** ou **Supérieur ou égal à**, puisque d'autres vérifications ne peuvent que les augmenter ; le reste attend une fenêtre pleine.
- **Une fenêtre sans vérifications.** Tant que la fenêtre n'a pas de vérifications, ou n'est pas encore pleine, **En l'absence de données** décide : **Ignore** attend, **Déclencheur** correspond, et **Treat As Zero** la juge comme si les vérifications manquantes n'avaient pas rempli la condition.

Les moyennes et les centiles lisent les valeurs des vérifications de toutes les sondes, comme **Moyenne** l'a toujours fait. **Comptage**, **Pourcentage** et **Changements d'état** sont proposés pour chaque filtre auquel une fenêtre est proposée : sur les moniteurs Website, API, Ping, IP et Port, pour le CPU, la mémoire, les disques et la charge d'un serveur, pour **Appareil SNMP en ligne** et le temps de réponse d'un équipement réseau, pour **Jours avant expiration** d'une surveillance de certificat SSL, et sur les moniteurs DNS, NTP, de base de données, de page de statut externe et d'état des sondes. **En ligne** d'un moniteur de serveur n'est pas compté : il est jugé sur le temps écoulé depuis le dernier rapport du serveur. Les moniteurs de métriques et autres moniteurs de télémétrie jugent plutôt la plage de temps de leur requête, avec l'agrégation propre à la requête, qui lit aussi les centiles.

### Exemple : un point d'accès en panne, et un autre instable

Un moniteur Ping vérifie un point d'accès de bureau chaque minute. Avant que les fenêtres puissent compter les vérifications, un point d'accès qui décrochait sans cesse ressemblait à un point d'accès en panne, ou à rien du tout. Ces trois critères, dans cet ordre, distinguent les deux :

| Critère | Filtre | Évaluer | Change l'état en |
| --- | --- | --- | --- |
| Le point d'accès est en panne | **En ligne** est **Faux** | **Toutes les valeurs**, **Pour les dernières** 5 minutes | **Hors ligne**, et déclare un incident de panne |
| Le point d'accès est instable | **En ligne** est **Faux** | **Changements d'état**, **Supérieur à** 5, **Pour les dernières** 1 heure | **Dégradé**, et déclare un incident d'instabilité |
| Le point d'accès est en ligne | **En ligne** est **Vrai** | Pas sur une période | **Opérationnel** |

Pour le deuxième, activez **Se rétablir uniquement quand une condition propre est remplie** avec **Changements d'état**, **Inférieur ou égal à** 1, **Pour les dernières** 1 heure : l'incident d'instabilité reste ouvert jusqu'à ce que le point d'accès soit stable pendant une heure, au lieu de se fermer dès la première minute où il répond. Pour alerter quand il échoue à plus de 30 pings en 8 heures, réglez plutôt le deuxième critère sur **Comptage**, **Supérieur à** 30, **Pour les dernières** 8 heures.

### Comparer une vérification à la précédente

**Vérification précédente** compare chaque vérification à la vérification précédente de la même sonde, et du même disque pour l'occupation d'un disque. **Pour les dernières** indique l'ancienneté maximale de cette vérification : choisissez donc une durée plus longue que l'intervalle de surveillance. Il est proposé pour les mêmes filtres que **Comptage**. Il est aussi proposé pour **Valeur de l'enregistrement DNS**, où il compare la réponse DNS entière à celle de la vérification précédente, avec **Différent de** ou **Égal à** : voir [Quand la réponse DNS change](/docs/monitor/dns-monitor#quand-la-réponse-dns-change).

Une valeur mesurée, comme un temps de réponse, correspond quand elle dépasse la vérification précédente de plus que l'écart réglé sous **Écart par rapport à la vérification précédente**, avec **Supérieur à**, ou lui est inférieure de plus que cet écart, avec **Inférieur à**. L'écart est une **Valeur dans l'unité de la vérification**, comme 200 ms, ou un **Pourcentage de la vérification précédente**, comme 50 %, et 0 correspond à toute hausse ou baisse. **Égal à** et **Différent de** comparent à la valeur précédente elle-même.

Un filtre vrai ou faux, comme **En ligne**, et un filtre sur le corps, un en-tête ou une expression correspondent à la vérification qui a commencé à remplir la condition : **En ligne** réglé sur **Faux** correspond à la vérification où le site est tombé, et pas de nouveau avant la prochaine panne.

Dans les deux cas, il correspond sur une seule vérification, et à la suivante le critère cesse d'agir. Pour qu'il garde le statut qu'il fixe ou laisse son incident ouvert, donnez-lui une condition de rétablissement à lui : voir [Quand un critère se rétablit](#quand-un-critère-se-rétablit).

Sans vérification précédente dans la fenêtre, comme à la première vérification du moniteur, pour une sonde tout juste ajoutée ou après une interruption, **En l'absence de données** décide : **Ignore** ne correspond pas, **Déclencheur** correspond, et **Treat As Zero** compare comme si la vérification précédente avait lu 0, ou n'avait pas rempli la condition.

La phrase sous les réglages de la fenêtre le relit : « Vérifier si "Temps de réponse (en ms)" dépasse de plus de 50 % la vérification précédente », ou « Vérifier si "En ligne" est faux lors de cette vérification, mais pas lors de la précédente ».

## Quand un critère se rétablit

Un critère cesse d'agir dès que ses filtres ne correspondent plus : à cette vérification, son incident et son alerte se résolvent, quand **Résoudre automatiquement l'incident** et **Résoudre automatiquement l'alerte** sont activés, et le statut du moniteur suit les critères qui correspondent alors.

**Se rétablir uniquement quand une condition propre est remplie** maintient le critère en vigueur après que ses filtres ne correspondent plus, jusqu'à ce que les filtres sous **Rétabli quand** correspondent. Ils partent de l'inverse des filtres du critère, sur les 10 dernières minutes, et peuvent utiliser tout ce qu'offre un filtre, comme une fenêtre qui compte les vérifications. Un critère est en vigueur tant que le moniteur a l'état qu'il définit ou qu'un incident ou une alerte qu'il a déclaré est ouvert. Tant qu'il tient, il compte comme une correspondance à sa place dans la liste : un critère au-dessus de lui qui correspond prend quand même le relais.

Quand aucun critère qui change le statut ne correspond, un moniteur qu'un critère a fait quitter son **État du moniteur par défaut** garde l'état qu'il a, tant qu'il a aussi un critère qui le ramène seulement à cet état sans rien ouvrir. C'est la marge de rétablissement : les modèles se déclenchent au-dessus de 90 % et reviennent à 81 % ou moins, donc à 89 % le moniteur reste où il est. Ses incidents et alertes se résolvent quand même lorsque leur propre critère ne correspond plus. Un moniteur sans un tel critère passe à son **État du moniteur par défaut**, comme toujours.

## Seulement certains jours et à certaines heures

**Évaluer ce critère uniquement certains jours et à certaines heures** définit les jours, **Heure de début** et **Heure de fin**, ainsi que **Fuseau horaire**, qui part du vôtre. En dehors de ces heures, le critère est ignoré comme un critère désactivé : il ne correspond à rien, donc ce qu'il a ouvert se résout, et le journal d'évaluation indique qu'il était hors de ses heures. Les heures se lisent sur l'horloge de ce fuseau horaire, donc 08:00 reste 08:00 après le changement d'heure, et des heures qui finissent plus tôt qu'elles ne commencent courent jusqu'au lendemain matin.

Les heures actives écrites avec l'API, Terraform ou le serveur MCP tombent les jours qu'elles nomment : les `startTime` et `endTime` de chaque plage hebdomadaire doivent tomber sur ses `startDay` et `endDay` dans le `activeHoursTimezone` du critère, sinon l'écriture est refusée avec un `400` qui nomme le critère et la plage et donne une heure du jour nommé à envoyer. Un jour omis est déduit de son heure. La mise à niveau de OneUptime a déplacé chaque plage enregistrée dont les heures tombaient sur un autre jour que celui qu'elle nommait, et ne tombaient sur ce jour dans aucun fuseau horaire, vers le jour qu'elle nomme, à la même heure de la journée, et l'a indiqué dans le fil d'activité du moniteur. Une plage qu'un fuseau horaire pouvait expliquer a été laissée telle quelle, et le critère est évalué comme avant : le critère affiche **Heures actives à vérifier** à côté de ses heures, et ses paramètres indiquent comment la plage a été enregistrée. Choisissez les jours voulus, puis enregistrez le moniteur.

## Quand les incidents et les alertes s'ouvrent et se ferment

Un critère qui déclare des incidents en ouvre un quand il correspond. Une fois le moniteur rétabli, l'incident se ferme de lui-même si le critère le prévoit.

```mermaid title="La vie d'un incident déclaré par un critère"
flowchart TB
    M["Une vérification<br/>correspond au critère"] --> Q{"L'incident qu'il a déclaré<br/>est-il encore ouvert ?"}
    Q -->|"Oui"| N["Rien de nouveau ne s'ouvre"]
    Q -->|"Non"| O["Un nouvel incident s'ouvre"]
    O --> K["Une vérification suivante<br/>correspond à un autre<br/>critère, ou à aucun"]
    N --> K
    K --> R{"Résolution automatique<br/>activée ?"}
    R -->|"Oui"| X["L'incident est résolu"]
    R -->|"Non"| H["Il reste ouvert<br/>jusqu'à ce qu'on<br/>le résolve"]
```

- **Un à la fois.** Tant qu'un incident déclaré par un critère est encore ouvert, le même critère qui correspond à nouveau n'en déclare pas d'autre. Les alertes fonctionnent de la même façon. Un moniteur qui regroupe par hôte ou par champ de la charge utile en garde un ouvert par hôte ou par valeur, et un critère de moniteur d'e-mails entrants avec **Ouvrir un nouvel incident pour chaque e-mail** en ouvre un par e-mail.
- **La fermeture.** Lors d'une vérification suivante où un autre critère correspond, ou aucun, un incident dont le critère a **Résoudre automatiquement l'incident** activé est résolu, de même qu'une alerte avec **Résoudre automatiquement l'alerte**. Les deux se trouvent sous **Plus de champs** dans l'incident ou l'alerte, et les critères avec lesquels démarre un nouveau moniteur les ont activés.
- **Quand les données antérieures ne peuvent pas être lues.** Certains filtres ont besoin de données d'avant la vérification : celui qui regarde une fenêtre de vérifications, ou celui qui compare avec ce qui est normal. Tant que OneUptime ne peut pas lire ces données, un tel critère n'est pas jugé, sauf si ses autres filtres suffisent à en décider : il n'ouvre rien, ce qu'il a ouvert reste ouvert, et le statut qu'il a défini est conservé. Les **Journaux de surveillance** indiquent de quel filtre il s'agit. Si cela dure une heure, les propriétaires du moniteur sont prévenus une fois. Il en va de même pour une [expression JavaScript](/docs/monitor/javascript-expression) qui a besoin de plus de temps ou de mémoire que la limite ne le permet.
- **Le critère qui agit.** Sur un moniteur qui s'arrête à la première correspondance, le premier critère qui correspond déclare les incidents de la vérification et crée ses alertes, même s'il ne change aucun statut et qu'un critère en dessous fixe le statut. Celui-ci n'ouvre rien à cette vérification : placez les critères qui changent le statut au-dessus de ceux qui ne font qu'alerter, le pire d'abord, comme ceux d'un nouveau moniteur, et le statut d'une vérification et son incident viennent du même critère.
- **Plusieurs sondes.** Un moniteur vérifié par plus d'une sonde ne change que lorsque ses sondes sont d'accord. Voir [Comment les critères sont évalués](/docs/monitor/create-monitor#comment-les-critères-sont-évalués).
- **Un moniteur parent en panne.** Sur la page **Configuration → Dépendances** d'un moniteur, **Dépend des moniteurs** nomme les moniteurs dont il dépend. Tant que l'un d'eux est dans un statut listé dans **Suspendre quand le statut du parent est** (n'importe quel statut hors ligne, si ce champ reste vide), le moniteur n'ouvre ni incident ni alerte. Son statut change toujours, et ce qui est ouvert se résout toujours.
- **La maintenance planifiée.** Un moniteur pris dans un événement de maintenance en cours n'est pas vérifié, donc ses critères ne s'exécutent pas. Voir [Vue d'ensemble de la maintenance planifiée](/docs/scheduled-maintenance/index).

Pour voir comment une vérification a été jugée, ouvrez la **Vue d'ensemble** du moniteur : la carte **Résumé du moniteur** montre quel critère a correspondu et ce que chacun a fait, y compris un incident ignoré parce qu'un autre était déjà ouvert. Sur un moniteur qui vérifie des métriques (un moniteur de métriques, ou un moniteur d'hôte, Kubernetes, Docker, Proxmox ou d'une autre infrastructure), la carte en haut de la vue d'ensemble trace ces métriques, avec la valeur de chaque critère dessinée comme une ligne : vous voyez ainsi à quel point elles sont proches de correspondre.

## Qui est prévenu quand il tombe en panne

**Quand il tombe en panne** dit en quelques phrases ce qui se passe quand le moniteur tombe en panne et qui est prévenu : le statut qu'il définit, l'incident ou l'alerte qu'il ouvre, qui reçoit un e-mail et qui il alerte, nommément. Chaque chose qui empêcherait quelqu'un d'être prévenu figure sur sa propre ligne, avec un lien vers la page qui la corrige. On le trouve dans la **Vue d'ensemble** d'un moniteur, sous ses critères sur sa page **Critères**, à l'étape des critères de **Créer un moniteur** pour le moniteur que vous configurez, et dans la configuration guidée d'un site web.

Il établit la chaîne comme le fait un vrai incident ou une vraie alerte : avec les règles de propriétaire, les règles de confidentialité, les règles d'étiquettes et les règles d'astreinte de votre projet, la règle d'incident des alertes qui transforme une alerte en incident, et les personnes que la première règle d'escalade de chaque politique d'astreinte atteint en ce moment. Une règle d'astreinte qui porte sur le propriétaire d'une alerte (**Propriétaire de l'alerte**) est évaluée sur les propriétaires que l'alerte aura : les personnes et équipes que ses critères désignent, les propriétaires de l'équipement réseau que surveille le moniteur et ceux qu'ajoutent les règles de propriétaire. Une variable de titre que seule une vérification remplit est affichée telle qu'elle est écrite. **Afficher la chaîne** l'ouvre ligne par ligne :

| Ligne | Ce qu'elle dit |
| --- | --- |
| **Statut** | Le statut que les critères définissent. |
| **Ouvre** | L'incident ou l'alerte, sa gravité entre parenthèses et son titre. |
| **E-mails** | Qui reçoit l'e-mail de création : ses propriétaires, ceux que les règles de propriétaire ajoutent, ou les Propriétaires du projet s'il n'en a aucun. Une personne que l'alerte d'astreinte atteint d'abord ne reçoit pas en plus l'e-mail de propriétaire. |
| **Règles de propriétaire** | Les règles de propriétaire qui ajoutent ses propriétaires. |
| **Privé** | Pourquoi il est privé : une règle de confidentialité ou les critères. Un incident privé n'apparaît sur aucune page de statut et ne prévient aucun abonné, et seuls ses propriétaires, les Propriétaires du projet et les Administrateurs du projet peuvent le voir. |
| **Règles d'étiquettes** | Les règles d'étiquettes dont les étiquettes changent les règles d'astreinte qui alertent. |
| **Règles d'astreinte** | Les règles d'astreinte qui lui correspondent. Pour une règle qui porte sur le propriétaire d'une alerte, la ligne dit quel propriétaire la fait correspondre. |
| **Politique d'astreinte** | Chaque politique que ces règles déclenchent : qui sa première règle d'escalade et les suivantes atteignent en ce moment et par quel moyen, si elle se répète, et qui elle n'atteint pas, et pourquoi. |
| **Pages de statut** | Les pages de statut qui l'affichent, chacune avec le groupe de moniteurs par lequel elle affiche le moniteur. |
| **Canaux de messagerie** | Les règles de notification Slack, Microsoft Teams, Mattermost et Matrix correspondantes qui publient lors des changements de statut, incidents ou alertes. |
| **Règle de regroupement** | La règle de regroupement d'alertes ou d'incidents qui le regroupe en un épisode, et qui cet épisode alerte : les règles d'astreinte d'épisode qui lui correspondent, les règles d'étiquettes d'épisode dont les étiquettes les font correspondre, et chaque politique par laquelle il alerte, avec les personnes qu'elle atteint en ce moment. La ligne dit aussi qui reçoit l'e-mail de création de l'épisode lui-même, quelles règles de propriétaire d'épisode ajoutent ses propriétaires et quelles règles de notification de messagerie publient à son sujet. Une règle qui n'ouvre l'épisode qu'une fois plusieurs incidents ou alertes correspondants en cours dit combien. Quand **Notifier sur l'épisode plutôt que chaque alerte** est activé dans une règle de regroupement d'alertes, la ligne dit aussi que les alertes de l'épisode n'alertent personne elles-mêmes, n'envoient pas d'e-mail aux propriétaires et ne publient rien dans le chat. Quand **Afficher les épisodes sur la page de statut** est activé dans une règle de regroupement d'incidents, la ligne dit aussi quelles pages de statut affichent l'épisode, ou qu'aucune ne l'affiche parce qu'il est privé. |
| **Règle d'incident** | Pour une alerte : la règle d'incident des alertes qui en déclare un incident, aussitôt ou une fois que l'alerte est restée ouverte, et cet incident, décrit comme tout incident. |
| **Flux de travail** | Les flux de travail activés déclenchés lorsque ce moniteur met à jour son statut ou ouvre un incident, une alerte ou un épisode public. |
| **Dépendances** | Les moniteurs en amont dont dépend ce moniteur, en indiquant quand l'un supprime actuellement les alertes. |
| **Maintenance** | Les fenêtres de maintenance planifiée en cours ou à venir qui couvrent ce moniteur. |

### Ce qui empêche de prévenir

| Ce qui l'empêche | Lien |
| --- | --- |
| Aucun critère ne change le statut ni n'ouvre d'incident ou d'alerte. | **Ouvrir les critères** |
| Personne n'est alerté : aucune règle d'astreinte ne correspond, ou le projet n'a pas encore de politique d'astreinte. | **Configurer les alertes d'astreinte** |
| Le moniteur ouvre des alertes, et seuls les incidents ont des règles d'astreinte. | **Configurer les alertes d'astreinte** |
| Une règle de regroupement d'alertes notifie sur l'épisode plutôt que pour chaque alerte, et aucune politique d'astreinte ne s'exécute pour l'épisode. | **Ouvrir les règles de regroupement** |
| Une politique d'astreinte n'a aucune règle d'escalade. | **Ouvrir la politique d'astreinte** |
| Une politique d'astreinte n'atteint personne en ce moment. | **Ouvrir la politique d'astreinte** |
| Une politique d'astreinte n'atteint personne en ce moment à un niveau d'escalade ultérieur. | **Ouvrir la politique d'astreinte** |
| Une politique d'astreinte a la répétition activée avec 0 répétition, elle s'arrête donc après un passage. | **Ouvrir la politique d'astreinte** |
| Une personne qu'une politique alerte est injoignable : elle s'est désinscrite, n'a aucune méthode vérifiée, n'est alertée que là où ses dernières alertes n'ont pas été livrées, ou n'a aucune règle pour la gravité dans un projet sans solution de repli. | **Ouvrir la disponibilité** |
| Les SMS, les appels, WhatsApp ou Telegram sont désactivés dans le projet. | **Ouvrir les canaux de notification** |
| Le projet n'a plus de solde pour les SMS et les appels (OneUptime Cloud). | **Ouvrir la facturation** |
| Le serveur ne peut pas encore envoyer d'e-mails ni de SMS, ni passer d'appels, ou les notifications push y sont désactivées. | **Ouvrir le tableau de bord admin**, pour les administrateurs du serveur |

Une alerte qu'une règle d'incident des alertes transforme en un incident qui alerte quelqu'un n'est pas une rupture : ce sont les politiques de l'incident qui sont vérifiées. Il en va de même d'un incident ou d'une alerte pour lequel seul l'épisode qu'ouvre sa règle de regroupement alerte quelqu'un : ce sont les politiques de l'épisode qui sont vérifiées.

Les propriétaires qui ne reçoivent pas d'e-mail sont listés après les ruptures, chacun avec la raison et l'endroit où il est désigné : une personne qui n'est pas membre du projet, une équipe sans aucun membre du projet (**Ouvrir l'équipe**), ou une équipe d'un autre projet, désignée dans les critères (**Ouvrir les critères**), sur l'équipement réseau que surveille le moniteur (**Ouvrir l'équipement réseau**) ou par une règle de propriétaire (**Ouvrir les règles de propriétaire**). Les propriétaires d'un épisode sont listés de la même façon, désignés dans sa règle de regroupement (**Ouvrir les règles de regroupement**) ou par une règle de propriétaire d'épisode. L'e-mail part quand même, aux propriétaires qu'il atteint ou aux Propriétaires du projet : ce ne sont donc pas des ruptures. La santé de la configuration les liste aussi, comme points à corriger.

### Revérifier, et ce que vous voyez

La réponse date au plus d'une minute, et **Revérifier** la recalcule. Quand une nouvelle vérification échoue, la carte garde la dernière réponse et indique pourquoi en dessous.

La carte ne nomme que ce que vous pouvez lire. Une politique d'astreinte, une règle, une page de statut ou un groupe de moniteurs que vous ne pouvez pas voir garde sa place sans son nom. D'un incident, d'une alerte ou d'un épisode privés que vous ne pourrez pas voir, elle indique seulement qu'il s'ouvre, sa gravité et qu'il est privé, avec la règle de confidentialité qui le rend privé. Lorsqu'un propriétaire vient d'un équipement réseau, d'un hôte, d'un cluster ou d'un service que vous ne pouvez pas voir, la carte indique que des propriétaires que vous ne pouvez pas voir reçoivent aussi un e-mail, sans leurs noms.

## Ce qu'un incident ou une alerte conserve de la vérification

Un incident ou une alerte qu'un moniteur ouvre conserve la vérification qui l'a ouvert, pour que vous puissiez voir pourquoi bien après la disparition des journaux du moniteur. Sous sa cause racine, la section **Détails de l'évaluation** nomme le critère qui a correspondu et, pour chaque filtre qui a correspondu, ce que la vérification a trouvé. **Afficher les détails** ajoute le reste des éléments, les filtres qui n'ont pas correspondu et la vérification elle-même : la requête, quand elle a eu lieu, depuis quelle sonde et ce qui a été renvoyé. Ce qu'un filtre a trouvé peut être :

- **Le champ.** L'endroit d'un corps JSON où un filtre **Corps de la réponse** a correspondu, par exemple `checks[1].status`, ou l'en-tête dans lequel un filtre **Valeur de l'en-tête de réponse** a correspondu.
- **Les valeurs.** Ce que contenait chaque valeur lue par une **Expression JavaScript** lors de son évaluation, par exemple `responseBody.status = "down"`.
- **Un extrait.** Un court passage de la réponse autour de la correspondance, mise en évidence : jamais le corps entier.

Les secrets et les données personnelles sont masqués avant que quoi que ce soit ne soit conservé : les en-têtes comme `Authorization`, `Cookie` et `Set-Cookie`, les champs dont le nom dit `password`, `token`, `key`, `session` ou `email`, et le texte qui ressemble à un jeton bearer, un JWT, un numéro de carte ou une adresse e-mail. L'URL de la requête est celle avec laquelle le moniteur a été configuré : `{{monitorSecrets.NAME}}` reste un nom, et une valeur de requête secrète est masquée. Les **Journaux de surveillance** du moniteur, et toute valeur qu'une cause racine cite, sont masqués de la même façon. Un incident ou une alerte ouverts à la main, ou avant que les détails de l'évaluation ne soient conservés, n'en ont pas.

> [!TIP]
> Lorsque les réponses d'un moniteur de site web ou d'API sont sensibles en elles-mêmes, désactivez **Conserver le contenu de la réponse** dans la carte **Contenu de la réponse** de sa page **Avancé → Paramètres**. Ses journaux de surveillance, incidents et alertes conservent alors les filtres qui ont correspondu, le code de statut et le temps de réponse, et aucune partie de la réponse. Un moniteur de requêtes entrantes a le même interrupteur pour les requêtes qu'il reçoit : **Conserver le contenu de la requête**, dans la carte **Contenu de la requête**. L'interrupteur s'applique aux vérifications exécutées, et aux incidents et alertes ouverts, après sa modification. La dernière requête dans la vue d'ensemble d'un moniteur de requêtes entrantes suit l'interrupteur aussitôt. La base de données propre à OneUptime garde toujours en entier la dernière vérification de chaque sonde et la dernière requête jusqu'à l'arrivée de la suivante, car elles sont évaluées de nouveau ; ce que l'interrupteur écarte n'est montré à personne.

## Combien de temps prend chaque vérification

Le résumé d'évaluation de chaque vérification, sous **Voir le résumé** dans les **Journaux de surveillance** du moniteur et pour la dernière vérification sur sa **Vue d'ensemble**, indique quand la vérification a été évaluée, combien de temps son évaluation a pris et, pour un moniteur qui juge chaque hôte, conteneur ou groupe séparément, combien de séries elle a évaluées. Ce temps court du moment où OneUptime a commencé à lire les données que la vérification juge jusqu'à l'écriture de son journal : la lecture des données, l'évaluation des critères et l'ouverture des incidents et des alertes.

Dans les **Journaux de surveillance**, la colonne **Durée de la vérification** indique le temps pris par chaque vérification et signale les vérifications lentes. Un tiret indique que la durée n'a pas été enregistrée.

Quand une évaluation prend trop de temps pour son moniteur, son résumé vous avertit. Trop long, c'est plus d'un dixième du temps entre deux vérifications du moniteur, jamais moins de 5 secondes et jamais plus d'une minute :

| Moniteur vérifié | Avertit après |
| --- | --- |
| Chaque minute | 6 secondes |
| Toutes les 5 minutes | 30 secondes |
| Toutes les 10 minutes ou moins souvent | 1 minute |
| À l'arrivée de ses résultats, comme les requêtes et e-mails entrants | 5 secondes |

Un dixième laisse à un moniteur la place de grandir dix fois avant que ses vérifications ne se chevauchent et prennent du retard : vous en êtes averti tôt. Sous 5 secondes, une vérification est correcte quelle que soit sa taille : évaluer 16 000 séries prend environ 2,5 secondes. Au-delà d'une minute, elle occupe un worker et les bases de données qu'elle lit pendant tout ce temps, quel que soit son intervalle. Pour l'accélérer, affinez les filtres de ses requêtes, regroupez par moins d'attributs ou vérifiez-la moins souvent.

## Quand les sondes vérifient

Une sonde ne vérifie pas tous ses moniteurs au même moment. Chaque moniteur a sa propre minute dans son intervalle, calculée à partir de l'ID du moniteur : un moniteur vérifié toutes les 5 minutes peut l'être à :01, :06 et :11, un autre à :03, :08 et :13. Une sonde a ainsi à peu près autant de moniteurs à vérifier d'une minute à l'autre, au lieu de tous ceux vérifiés toutes les 15 minutes en même temps, quatre fois par heure. Cette minute reste la même quand OneUptime redémarre et après une mise à niveau, et toutes les sondes d'un moniteur le vérifient dans la même minute, pour pouvoir s'accorder sur son statut.

Chaque moniteur garde son intervalle : ses vérifications sont exactement aussi espacées qu'avant. Ce qui change, c'est le moment de l'intervalle où elles s'exécutent, et de moins d'une heure : un moniteur vérifié chaque jour l'est dans la première heure après minuit UTC. Un moniteur vérifié chaque minute n'a pas d'autre minute où aller, et rien ne change pour lui. La **Vue d'ensemble** du moniteur indique quand sa prochaine vérification est prévue.

Pour qu'un moniteur soit vérifié à des heures exactes, réglez son intervalle, par l'[API](/docs/api-reference/api-reference) ou [Terraform](/docs/terraform/quick-start), sur une expression cron qui les nomme, en UTC. OneUptime la respecte exactement comme elle est écrite :

| Expression cron | Quand le moniteur est vérifié |
| --- | --- |
| `0,15,30,45 * * * *` | Chaque heure à :00, :15, :30 et :45 |
| `0 0-23 * * *` | Chaque heure, à l'heure pile |
| `0 0 * * 0-6` | Chaque jour à 00:00 |
| `0 9 * * 1-5` | Du lundi au vendredi à 09:00 |

Une expression qui dit seulement à quelle fréquence est répartie, car c'est celle que règle la liste des intervalles du tableau de bord : `*/15 * * * *`, `0 * * * *`, `0 */6 * * *` ou `0 0 * * *`.

Juste après la mise à niveau vers une version de OneUptime qui répartit ces vérifications, chaque moniteur est vérifié une fois encore à l'heure que lui donnait l'ancien calendrier, puis à sa propre minute.

## Quand les moniteurs de télémétrie vérifient

Les moniteurs qui lisent la télémétrie, comme les moniteurs de journaux, de métriques, de traces, Kubernetes, d'hôte et Docker, ne sont pas tous vérifiés au même moment. Chacun a son propre moment dans son intervalle, calculé à partir de l'ID du moniteur : un moniteur vérifié chaque minute s'exécute à la même seconde de chaque minute, un moniteur vérifié toutes les 5 minutes au même moment de chaque période de 5 minutes, et un moniteur vérifié toutes les heures ou moins souvent dans les 5 premières minutes de l'heure ou du jour que donne son intervalle. Ce moment reste le même quand OneUptime redémarre et sur chaque serveur, si bien que le stockage de télémétrie est lu un peu à la fois au fil de la minute plutôt que par tous les moniteurs en même temps.

Chaque moniteur garde son intervalle : ses vérifications sont exactement aussi espacées qu'avant. Chaque vérification juge la fenêtre qui se termine à son moment, même quand elle s'exécute plus tard, par exemple pendant que OneUptime est occupé, ou quand une vérification qui a échoué est réessayée quelques secondes plus tard. Une fenêtre aussi longue que l'intervalle couvre donc exactement le temps écoulé depuis la vérification précédente : aucune donnée n'est jugée deux fois, et aucune n'est laissée de côté. Une fenêtre inclut son début mais pas sa fin : une donnée horodatée exactement au moment où une fenêtre se termine et où la suivante commence est donc jugée une seule fois, par la vérification suivante. Le résumé d'évaluation d'une vérification, sous **Voir le résumé** dans les **Journaux de surveillance** du moniteur, indique quelle fenêtre elle a jugée, tout comme la cause racine d'un incident ou d'une alerte qu'elle ouvre. Tant que OneUptime a plus d'une minute de retard dans la lecture de la télémétrie qu'il a reçue, la fenêtre d'une vérification se termine plutôt à l'endroit où OneUptime en est de sa lecture, si bien qu'une vérification ne juge jamais de données qui attendent encore d'être lues. Si OneUptime prend tant de retard que la prochaine vérification d'un moniteur est prévue avant que la précédente n'ait commencé, seule la précédente s'exécute, pour sa propre fenêtre, et la fenêtre suivante n'est pas vérifiée.

Les agents et les collecteurs envoient la télémétrie par lots, si bien que les dernières secondes d'une fenêtre arrivent après sa fin. Une vérification les attend quand la suivante ne les relit pas, par exemple avec une fenêtre de 1 minute vérifiée chaque minute : elle juge sa fenêtre 20 secondes après la fin, ou jusqu'à une minute après tant que OneUptime enregistre encore ce qu'il a reçu. Avec une fenêtre plus longue, par exemple 5 minutes vérifiées chaque minute, une vérification juge aussitôt, et la suivante compte ce qui arrive en retard. La télémétrie compte selon l'heure qu'elle porte, pas selon son arrivée : si la vôtre arrive avec plus de 20 secondes de retard, choisissez une fenêtre plus longue. Les événements de sécurité comptent à partir de leur arrivée, tout comme un plantage, un ANR ou un blocage d'une application mobile, qui n'est souvent envoyé qu'à la prochaine ouverture de l'application. Ce qui arrive plus d'un jour après s'être produit n'est pas compté.

Ce qui change, c'est le moment de l'intervalle où une vérification s'exécute : jusqu'à un intervalle plus tard, et jamais plus de 5 minutes plus tard. Un incident ou une alerte peut s'ouvrir jusqu'à ce délai plus tard que si chaque vérification s'exécutait au début de son intervalle, et parfois plus tôt. La **Vue d'ensemble** du moniteur indique quand sa prochaine vérification est prévue.

Un nouveau moniteur est vérifié quelques secondes après sa création, pour la fenêtre qui se termine alors, puis à son propre moment. Il en va de même pour un moniteur qui a manqué des vérifications pendant qu'il était désactivé ou pendant que OneUptime était arrêté. Quand vous modifiez l'intervalle d'un moniteur, sa prochaine vérification passe au nouvel intervalle. Juste après la mise à niveau vers une version de OneUptime qui répartit les vérifications, chaque moniteur est vérifié une fois encore à l'heure que lui donnait l'ancien calendrier, puis à son propre moment.

## Modifier les critères d'un moniteur

:::steps
### Ouvrir la page des critères

Allez dans **Moniteurs** et ouvrez le moniteur. Dépliez **Configuration** dans son menu latéral et cliquez sur **Critères**. La carte **Critères** montre chaque critère, ce qu'il vérifie et ce qu'il fait.

### Cliquer sur Modifier les critères de surveillance

L'éditeur affiche chaque critère déplié. Cliquez sur l'en-tête d'un critère pour le replier sur une ligne : son nom, son nombre de filtres et ce qu'il fait.

### Ajouter, modifier ou réordonner des critères

**Ajouter un critère** en ajoute un en bas, déplié et nommé d'après son filtre. Faites glisser un critère par la poignée à sa gauche pour le déplacer : la première correspondance l'emporte, placez donc le pire cas en premier. **Supprimer le critère** en retire un ; un moniteur garde au moins un critère.

### Enregistrer les critères

Cliquez sur **Enregistrer les modifications**. La vérification suivante est jugée selon les nouveaux critères. Un incident ou une alerte ouverts dont vous avez supprimé les critères sont résolus à l'enregistrement s'ils étaient configurés pour se résoudre automatiquement, car plus rien ne pourrait les résoudre ensuite : leur chronologie indique pourquoi.

### Tester le moniteur

Sur un moniteur vérifié par des sondes, cliquez sur **Tester le moniteur** sur la carte : le test démarre sur une sonde qui vérifie le moniteur. Choisissez-en une autre sous **Sélectionner la sonde** si vous le souhaitez, puis cliquez sur **Exécuter le test**. **Résultat du test du moniteur** montre ce que la vérification a trouvé. Il dit aussi à quel critère la réponse correspond et ce qui s'ensuivrait : le statut, l'incident ou l'alerte, et qui est prévenu.
:::

Un moniteur manuel n'a pas de critères : vous définissez son statut vous-même. Voir [Mettre à jour le statut](/docs/monitor/manual-monitor#mettre-à-jour-létat).

## Statuts de moniteur

Un moniteur est toujours dans l'un des statuts de votre projet. Un nouveau projet en a trois, du plus sain au pire :

| Statut | Place | Couleur | Ce que OneUptime en fait |
| --- | --- | --- | --- |
| **Opérationnel** | 1 | Vert | Les nouveaux moniteurs commencent dans ce statut, et c'est l'**État du moniteur par défaut** d'un nouveau moniteur. Intégré. |
| **Dégradé** | 2 | Jaune | Rien de lui-même : c'est un de vos critères qui y place un moniteur. |
| **Hors ligne** | 3 | Rouge | Le critère hors ligne d'un nouveau moniteur l'y place, et OneUptime considère un moniteur dans ce statut comme en panne. Intégré. |

La liste est un ordre. Là où des moniteurs sont affichés ensemble, le statut le plus bas dans la liste l'emporte : un groupe de moniteurs, un groupe de page de statut et le statut global d'une page de statut affichent chacun le pire statut de leurs moniteurs.

### Où un statut compte

| Où | Ce que le statut décide |
| --- | --- |
| La liste **Moniteurs** | Le statut actuel de chaque moniteur. **Non opérationnel** liste les moniteurs dans n'importe quel statut sauf l'opérationnel, avec un compteur rouge à côté. Les moniteurs dont la surveillance est désactivée en sont exclus : rien ne les vérifie, et **Désactivé** les liste. **Désactivé** se trouve sous **Tous les moniteurs** dans le menu latéral, avec un compteur gris : désactiver la surveillance est un choix, pas une panne. À côté de **Non opérationnel**, sous **Attention requise**, **Sondes déconnectées** liste les moniteurs dont les sondes activées sont toutes déconnectées, et **Aucune sonde activée** les moniteurs qu'aucune sonde activée ne vérifie : leurs sondes sont toutes désactivées, ou ils n'en ont aucune. |
| Pages de statut | La couleur de chaque ligne, et sa disponibilité : seuls les statuts de **Compte comme indisponibilité** de la page comptent contre elle. Une nouvelle page de statut commence avec tous les statuts sauf l'opérationnel. Voir [Choisir ce qui s'affiche sur la page](/docs/status-pages/index#choisir-ce-qui-saffiche-sur-la-page). |
| Groupes de moniteurs | Le statut du groupe : le pire de ses moniteurs. Voir [Groupes de moniteurs](/docs/monitor/monitor-groups). |
| Sites réseau | La santé du site auquel le moniteur est rattaché : son statut y compte à côté des équipements réseau. Voir [Moniteurs d'un site](/docs/monitor/network-sites#moniteurs-dun-site). |
| SLO | L'indisponibilité qu'un SLO compte, d'après sa propre liste de statuts. Voir [Quels statuts comptent comme indisponibilité](/docs/slo/introduction#quels-statuts-comptent-comme-indisponibilité). |
| Dépendances | Si un moniteur parent retient les incidents et alertes de ses moniteurs dépendants : par défaut, tant qu'il est dans un statut hors ligne. |

Un statut que vous ajoutez plus tard n'est pas ajouté à la liste **Compte comme indisponibilité** d'une page de statut existante : ajoutez-le vous-même.

### Ajouter votre propre statut

:::steps
### Ouvrir Statut du moniteur

Allez dans **Moniteurs → Paramètres → Statut du moniteur**. **Paramètres** est replié dans le menu latéral : dépliez-le d'abord. La carte **Statuts de moniteur** liste les statuts du plus sain au pire.

### Créer le statut

Cliquez sur **Créer : Statut du moniteur** et renseignez **Nom**, **Description** et **Couleur**. Le nouveau statut se place juste au-dessus du statut hors ligne, pour qu'une panne reste le pire.

### Le mettre à sa place

Faites glisser le statut par sa poignée. Un statut plus bas dans la liste est considéré comme pire que tous les statuts au-dessus.

### L'utiliser dans un critère

Un statut ne fait rien tant qu'aucun critère n'y place de moniteurs. Choisissez-le dans **Modifier le statut du moniteur en** sur le critère qui doit le définir.
:::

Les statuts opérationnel et hors ligne sont marqués **Intégré** : vous pouvez les renommer et changer leur couleur, mais pas les supprimer. Par l'API et Terraform, vous pouvez marquer d'autres statuts comme opérationnels ou hors ligne, et un projet garde toujours au moins un statut de chaque type. Sur OneUptime Cloud, créer ou modifier un statut nécessite le plan Growth. Gérer les statuts demande le rôle Propriétaire du projet, Administrateur du projet ou Administrateur des moniteurs, ou un rôle personnalisé avec l'autorisation de statut de moniteur correspondante.

### La chronologie des statuts

Chaque changement de statut est conservé dans la **Chronologie de statut** du moniteur : quand il a commencé, combien de temps il a duré, et **Voir la cause** pour le critère qui l'a défini. **Créer : Événement de statut du moniteur** ajoute un statut à la main. Un statut déjà terminé quand il est ajouté ne fait partie que de l'historique : les propriétaires du moniteur ne sont pas avertis qu'il a ce statut. Sur un moniteur vérifié par des sondes, la vérification suivante qui correspond à un critère avec un statut redéfinit ce statut.

Un changement de statut ne notifie les propriétaires du moniteur que s'ils ont activé **Statut du moniteur modifié** dans leurs paramètres de notification : c'est désactivé au départ. Voir [Ce qui est activé pour un nouveau membre](/docs/notifications/notification-settings#ce-qui-est-activé-pour-un-nouveau-membre).

## Archiver un statut de moniteur

Archivez un statut que votre équipe ne doit plus utiliser, au lieu de le supprimer. L'archivage ne modifie aucun moniteur : un moniteur avec ce statut le garde jusqu'à ce que son statut change, et sa chronologie de statuts l'affiche toujours.

- **Archiver** se trouve dans le menu **⋯** de la ligne. Il demande d'abord confirmation et liste les critères de moniteur, modèles et pages de statut configurés pour utiliser le statut : ils continuent à l'utiliser tant que vous ne les modifiez pas.
- **Personne ne peut plus le choisir.** Un critère, le menu de statut d'un moniteur, le statut de moniteur d'un incident ou d'un événement de maintenance et les statuts d'indisponibilité d'une page de statut l'excluent. L'API, Terraform et MCP le refusent.
- **Les statuts archivés sont listés à part**, dans la section repliée **Statuts de moniteur archivés** sous le tableau. **Désarchiver** en remet un tel qu'il était.
- **Les statuts intégrés ne peuvent pas être archivés.** Les nouveaux moniteurs commencent avec le statut opérationnel, et OneUptime considère qu'un moniteur avec le statut hors ligne est hors service. Leur **Archiver** est verrouillé, avec la raison.

## Dépannage

:::details Le site est en panne, mais le moniteur reste opérationnel
Un critère plus haut dans la liste a correspondu en premier. Ouvrez **Configuration → Critères** et vérifiez l'ordre : le critère sain vient en dernier. Vérifiez aussi que le critère hors ligne a **Activer ce critère** activé, et que son action **Lorsque les filtres correspondent, modifier le statut du moniteur.** est activée avec un statut choisi.
:::

:::details Aucun incident ne s'est ouvert quand le moniteur est tombé
Vérifiez le critère qui a correspondu : **Lorsque les filtres correspondent, déclarer un incident.** doit être activé. Un incident n'est pas déclaré tant que l'incident du même critère est encore ouvert, tant qu'un moniteur parent de **Dépend des moniteurs** est en panne, ou tant que le moniteur est en maintenance planifiée. La carte **Résumé du moniteur** de la **Vue d'ensemble** du moniteur indique lequel.

Un critère au-dessus qui ne change aucun statut, comme une alerte de réponse lente, peut correspondre en premier : il crée son alerte, le critère en dessous fixe le statut et ne déclare son incident qu'à une vérification où il est la première correspondance. Faites glisser les critères qui changent le statut au-dessus de ceux qui ne font qu'alerter.
:::

:::details Le moniteur est revenu à son statut par défaut alors qu'une alerte restait ouverte
Le critère de l'alerte ne change aucun statut : il ne retient donc pas le moniteur dans le statut fixé par une vérification précédente. Le premier critère qui correspond et change le statut le fixe, et quand aucun ne le fait, le moniteur passe à son **État du moniteur par défaut**. Pour garder un statut tant qu'un problème dure, donnez au critère qui le fixe une condition de rétablissement qui lui est propre : voir [Quand un critère se rétablit](#quand-un-critère-se-rétablit).
:::

:::details L'incident reste ouvert après le rétablissement du moniteur
Ouvrez le critère de l'incident et dépliez **Plus de champs** dans son incident : **Résoudre automatiquement l'incident** doit être activé. Supprimer le critère d'un incident, ou synchroniser un modèle qui ne l'a plus, résout l'incident s'il était configuré pour se résoudre automatiquement, tout comme retirer l'incident d'un critère que vous gardez, par l'API, Terraform ou la synchronisation d'un modèle. Celui resté ouvert par un tel changement dans une version antérieure de OneUptime, ou qui doit être résolu à la main, vous le résolvez vous-même.
:::

:::details Le bouton de suppression de Hors ligne est verrouillé
**Opérationnel** et **Hors ligne** sont intégrés : OneUptime y place des moniteurs, ils peuvent donc être renommés mais pas supprimés. Supprimez plutôt l'un de vos propres statuts, ou renommez le statut intégré.
:::

## Étapes suivantes

:::cards
- [Créer un moniteur](/docs/monitor/create-monitor): Les trois étapes d'un nouveau moniteur.
- [Modèles d'incident et d'alerte](/docs/monitor/incident-alert-templating): Insérer des valeurs de la vérification dans les titres et descriptions.
- [Groupes de moniteurs](/docs/monitor/monitor-groups): Regrouper plusieurs moniteurs en un seul statut.
- [Vue d'ensemble des incidents](/docs/incidents/index): Ce qui se passe après qu'un critère a déclaré un incident.
:::
