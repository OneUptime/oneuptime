# Surveillance de certificat SSL

Un moniteur de certificat SSL vérifie les certificats TLS que présentent vos sites et services, comme le fait un navigateur, et vous avertit avant leur expiration. Il met aussi le moniteur hors ligne quand un certificat n'est plus valide : expiré, révoqué par son émetteur, auto-signé, émis pour un autre nom d'hôte, ou par une autorité à laquelle les navigateurs ne font pas confiance.

:::cards
- [Créer le moniteur](#créer-un-moniteur-de-certificat-ssl): Six étapes dans le tableau de bord.
- [Critères par défaut](#critères-par-défaut): Un avertissement d'expiration 14 jours à l'avance, sans rien configurer.
- [Critères de surveillance](#critères-de-surveillance): Validité, expiration, révocation et certificats auto-signés.
- [Dépannage](#dépannage): Certificats auto-signés et internes, et vérification de la révocation.
:::

## Fonctionnement

À chaque vérification, une sonde ouvre une connexion TLS vers l'hôte et le port de l'URL, le port `443` sauf si l'URL en indique un autre, et vérifie le certificat comme le ferait un navigateur : un émetteur de confiance, un nom d'hôte qui correspond et des dates qui incluent aujourd'hui. Si le certificat échoue à la vérification, la sonde le lit quand même, donc sa date d'expiration, son émetteur et ses empreintes sont enregistrés dans tous les cas. Une connexion qui échoue, expire ou présente un certificat invalide est retentée, dans la limite du nombre de tentatives que vous autorisez. OneUptime passe ensuite le résultat au crible des critères du moniteur.

Un certificat qui passe ces vérifications est aussi contrôlé pour la révocation, comme le fait un navigateur. La sonde lit la réponse OCSP que le serveur envoie avec son certificat, s'il y en a une, puis interroge le répondeur OCSP de l'émetteur indiqué dans le certificat et, seulement s'il ne donne pas de réponse, lit la liste de révocation de certificats (CRL) de l'émetteur. Elle ne fait confiance qu'à une réponse à jour signée par l'émetteur ou par un répondeur que l'émetteur a autorisé, et elle vérifie le certificat du serveur lui-même, pas les certificats intermédiaires. Un certificat révoqué n'est pas valide. Quand aucune réponse signée ne peut être obtenue, le statut de révocation est inconnu et, comme dans un navigateur, le certificat n'est pas traité comme révoqué.

Une réponse est conservée jusqu'à la prochaine mise à jour de l'émetteur, pendant une heure au plus, et une recherche qui a échoué est retentée après 5 minutes. Un nouveau certificat est donc vérifié tout de suite, et un certificat révoqué pendant qu'il est utilisé est détecté en moins d'une heure.

```mermaid title="Comment les critères par défaut jugent un certificat"
flowchart TB
    connect["Négociation TLS,<br/>vérifiée comme un navigateur"] --> valid{"Certificat valide ?"}
    valid -->|"Non, ou pas de réponse"| offline["Hors ligne,<br/>incident déclaré"]
    valid -->|"Oui"| soon{"Expire dans<br/>14 jours ou moins ?"}
    soon -->|"Oui"| alert["Alerte,<br/>état inchangé"]
    soon -->|"Non"| ok["Opérationnel"]
```

Une sonde qui a perdu sa propre connexion réseau ne rapporte aucun résultat, elle ne peut donc pas marquer votre certificat comme invalide.

## Avant de commencer

- **Un rôle qui peut créer des moniteurs** : Propriétaire du projet, Administrateur du projet, Membre du projet, Administrateur des moniteurs ou Membre des moniteurs, ou un rôle personnalisé avec l'autorisation Create Monitor.
- **Une sonde qui peut joindre l'hôte et le port.** Les sondes par défaut de votre projet sont choisies pour chaque nouveau moniteur. Un service sur un réseau privé a besoin d'une [sonde personnalisée](/docs/probe/custom-probe) dans ce réseau.

## Créer un moniteur de certificat SSL

:::steps
### Commencer un nouveau moniteur

Allez dans **Moniteurs** et cliquez sur **Créer un moniteur**. Sous **Type de moniteur**, choisissez **Certificat SSL**.

### Saisir l'URL

Dans **URL du site web**, saisissez le site dont le certificat doit être vérifié, comme `https://example.com`. Pour un service sur un autre port, indiquez-le : `https://example.com:8443`.

### Le nommer

Le **Nom** se remplit à partir de ce que vous avez saisi, par exemple `example.com`. Gardez-le ou saisissez le vôtre, comme `example.com certificate`, puis cliquez sur **Suivant**.

### Le tester

Cliquez sur **Tester le moniteur** : le test démarre sur une sonde qui vérifie le moniteur. Choisissez-en une autre sous **Sélectionner la sonde** si vous le souhaitez, puis cliquez sur **Exécuter le test**. **Résultat du test du moniteur** montre le certificat que la sonde a reçu, avec son émetteur et sa date d'expiration. Il dit aussi à quel critère la réponse correspond et ce qui s'ensuivrait : le statut, l'incident ou l'alerte, et qui est prévenu.

### Passer en revue les critères

**Critères** commence avec les [critères par défaut](#critères-par-défaut) : hors ligne quand le certificat n'est pas valide, une alerte quand il expire dans 14 jours ou moins. Modifiez-les si besoin, puis cliquez sur **Suivant**.

### Choisir les sondes et créer

Gardez ou changez les **Sondes** et l'**Intervalle de surveillance** (il commence à **Toutes les 5 minutes** ; les moniteurs de certificat SSL se voient proposer 5 minutes ou plus), puis cliquez sur **Créer un moniteur**. La page du moniteur s'ouvre.
:::

## Options de configuration

| Champ | Par défaut | Ce qu'il faut saisir |
| --- | --- | --- |
| **URL du site web** | Aucune | Le site dont le certificat est vérifié, comme `https://example.com` ou `https://example.com:8443`. Seuls l'hôte et le port sont utilisés ; le chemin est ignoré. |
| **Délai d'expiration de la requête (secondes)** (sous **Plus de champs**) | `60` | Combien de temps attendre la négociation TLS à chaque tentative. Le maximum est de 60 secondes. |
| **Tentatives en cas d'échec** (sous **Plus de champs**) | Valeur par défaut de la sonde, généralement `3` | Combien de fois retenter une tentative échouée. Le maximum est 3. |

**Tentatives en cas d'échec** compte les nouvelles tentatives _après_ la première, donc `0` exécute la vérification une fois et `2` jusqu'à trois fois. Laissé vide, le champ prend la valeur par défaut de la sonde : 3, sauf si `PROBE_MONITOR_RETRY_LIMIT` de la sonde indique autre chose. Les échecs de connexion, les échecs de validation du certificat et les expirations sont tous retentés, avec une pause d'une seconde entre les tentatives.

## Critères de surveillance

Les critères décident quand le certificat compte comme bon, dégradé ou défaillant, et si cela déclare un incident ou crée une alerte. Chaque critère vérifie un ou plusieurs filtres :

| Filtre | Conditions | Ce qu'il vérifie |
| --- | --- | --- |
| **Certificat valide** | **Vrai**, **Faux** | Le certificat passe les vérifications d'un navigateur : un émetteur de confiance, un nom d'hôte qui correspond, des dates qui incluent aujourd'hui, et aucune révocation par son émetteur. **Faux** quand le point de terminaison n'a pas répondu. |
| **Certificat non valide** | **Vrai**, **Faux** | Le contraire de **Certificat valide** : **Vrai** quand le certificat échoue à ces vérifications ou n'a pas pu être vérifié. |
| **Certificat expiré** | **Vrai**, **Faux** | La date d'expiration du certificat est passée. |
| **Certificat révoqué** | **Vrai**, **Faux** | L'émetteur du certificat l'a révoqué. **Faux** quand l'émetteur indique qu'il n'est pas révoqué, et quand cela n'a pas pu être vérifié. |
| **Certificat auto-signé** | **Vrai**, **Faux** | Le certificat, ou l'un de ceux de sa chaîne, est auto-signé. |
| **Prend en charge l'échange de clés post-quantique** | **Vrai**, **Faux** | Le point de terminaison négocie un groupe hybride post-quantique d'échange de clés TLS 1.3 (`X25519MLKEM768`, `SecP256r1MLKEM768` ou `SecP384r1MLKEM1024`). Non évalué lorsque la vérification n'a pas pu s'exécuter. |
| **Jours avant expiration** | **Supérieur à**, **Inférieur à**, **Supérieur ou égal à**, **Inférieur ou égal à** | Les jours avant l'expiration du certificat. |
| **Heures avant expiration** | **Supérieur à**, **Inférieur à**, **Supérieur ou égal à**, **Inférieur ou égal à** | Les heures avant l'expiration du certificat. |

**Jours avant expiration** compte des jours entiers : un certificat qui expire dans 14 jours et 20 heures a encore 14 jours. **Heures avant expiration** compte des heures entières de la même manière.

**Jours avant expiration** propose aussi **Évaluer ce critère sur une période donnée**, et avec **Vérification précédente** il compare chaque vérification à la précédente de la même sonde. **Inférieur à** avec une **Valeur dans l'unité de la vérification** de `1` correspond quand les jours restants ont baissé de plus d'un depuis la vérification précédente, comme lorsque le certificat a été remplacé par un autre qui expire plus tôt. **Supérieur à** correspond quand ils ont augmenté, comme lorsque le certificat a été renouvelé. Voir [Comparer une vérification à la précédente](/docs/monitor/criteria-and-statuses#comparer-une-vérification-à-la-précédente).

Avec deux filtres ou plus, **Condition de correspondance** décide si **Tous** doivent correspondre ou si **Au moins un** suffit. Les **Actions** d'un critère décident de ce qu'il fait : changer l'état du moniteur, créer une alerte, déclarer un incident, ou plusieurs de ces actions.

### Critères par défaut

Un nouveau moniteur de certificat SSL commence avec trois critères, donc il vous avertit avant l'expiration d'un certificat sans rien configurer :

1. **Certificat non valide** — le certificat a expiré, a été révoqué par son émetteur, est auto-signé, a été émis pour un autre nom d'hôte ou par une autorité non fiable, ou n'a pas pu être vérifié parce que le point de terminaison n'a pas répondu. Le moniteur est marqué **Hors ligne** et un incident appelé « Le certificat de _nom du moniteur_ n'est pas valide » est créé. Sa cause racine indique lequel de ces cas s'est produit et, pour un certificat révoqué, quand et pourquoi son émetteur l'a révoqué. L'incident se résout de lui-même dès que le certificat est de nouveau valide.
2. **Certificat bientôt expiré** — le certificat est valide mais expire dans 14 jours ou moins. Une **alerte** appelée « Le certificat de _nom du moniteur_ expire bientôt » est créée.
3. **Certificat valide** — le moniteur est marqué **Opérationnel**.

L'avertissement « bientôt expiré » est une alerte, pas un incident : il n'apparaît pas sur vos pages de statut, il ne prévient personne tant que vous n'y ajoutez pas une politique d'astreinte, et il ne change pas l'état du moniteur. Il utilise la deuxième gravité d'alerte de votre projet, **Faible** sur un nouveau projet. Quand le certificat renouvelé est pris en compte, le moniteur revient sur « Certificat valide » et l'alerte se résout d'elle-même.

Les critères sont vérifiés de haut en bas, et le premier qui correspond décide de ce qui se passe. C'est pourquoi « bientôt expiré » se trouve au-dessus de « valide » : un certificat qui va expirer est encore valide, il correspondrait donc aux deux.

Pour être averti plus tôt, changez la valeur du filtre **Jours avant expiration** dans le critère « bientôt expiré », par exemple à `30`. Pour faire prévenir quelqu'un à la place, ouvrez les **Actions** de ce critère : activez **Lorsque les filtres correspondent, déclarer un incident.**, ou gardez l'alerte et ajoutez-lui une politique d'astreinte sous **Politiques d'astreinte**.

:::details Ajouter l'avertissement à un moniteur créé avant son existence
Les moniteurs créés avant que OneUptime n'ajoute cet avertissement n'ont pas de critère « bientôt expiré ». Pour l'ajouter :

1. Sur le moniteur, ouvrez **Configuration → Critères** et cliquez sur **Modifier les critères**.
2. Cliquez sur **Ajouter un critère**. Réglez son filtre sur **Certificat valide** / **Vrai**, cliquez sur **Ajouter un filtre** et réglez le second sur **Jours avant expiration** / **Inférieur ou égal à** / `14`. Laissez **Condition de correspondance** sur **Tous** (il apparaît sous les filtres dès qu'il y en a deux).
3. Sous **Actions**, activez **Lorsque les filtres correspondent, créer une alerte.** et laissez **Lorsque les filtres correspondent, modifier le statut du moniteur.** désactivé, pour qu'il crée une alerte sans changer l'état du moniteur.
4. Faites glisser le nouveau critère au-dessus du critère qui marque le moniteur en ligne, puis enregistrez.
:::

### Exemples de critères

| Objectif | Filtre | Condition | Valeur |
| --- | --- | --- | --- |
| Avertir un mois à l'avance | **Jours avant expiration** | **Inférieur ou égal à** | `30` |
| Prévenir quelqu'un le dernier jour | **Heures avant expiration** | **Inférieur à** | `24` |
| Hors ligne seulement une fois le certificat expiré | **Certificat expiré** | **Vrai** | — |
| Signaler un certificat auto-signé | **Certificat auto-signé** | **Vrai** | — |
| Prévenir l'équipe de sécurité quand l'émetteur révoque le certificat | **Certificat révoqué** | **Vrai** | — |

Un critère sur l'expiration doit se trouver au-dessus du critère qui marque le certificat valide : un certificat sur le point d'expirer est encore valide, et le premier critère qui correspond l'emporte. De même, un certificat révoqué n'est pas non plus valide, donc un critère sur **Certificat révoqué** doit se trouver au-dessus du critère « non valide ».

## Bonnes pratiques

1. **Gardez-vous le temps de renouveler** — L'avertissement par défaut arrive 14 jours avant l'expiration, ce qui convient aux certificats qui se renouvellent d'eux-mêmes. Si le renouvellement vous prend plus de temps (un certificat acheté, ou un processus de changement), passez-le à 30 jours.
2. **Surveillez chaque point de terminaison** — Si vous avez plusieurs domaines ou sous-domaines, créez un moniteur pour chacun. Chacun peut avoir son propre certificat.
3. **Pensez aux autres ports** — Les services qui servent du TLS sur un autre port que `443`, comme `8443`, ont aussi des certificats. Mettez le port dans l'URL.
4. **Vérifiez après le renouvellement** — Après avoir renouvelé un certificat, regardez le résultat suivant du moniteur : la date d'expiration affichée doit être la nouvelle.

## Dépannage

:::details Le certificat est correct dans mon navigateur, mais le moniteur dit qu'il n'est pas valide
La cause racine de l'incident dit pourquoi. Une cause fréquente est un serveur qui envoie son certificat sans les certificats intermédiaires : les navigateurs comblent souvent le manque eux-mêmes, la sonde non. Configurez le serveur pour qu'il envoie la chaîne complète. Une autre est une URL dont le nom d'hôte ne figure pas sur le certificat.
:::

:::details Je surveille un service interne avec un certificat auto-signé
Un certificat auto-signé n'est jamais valide, donc les critères par défaut gardent le moniteur hors ligne. **Certificat auto-signé**, **Certificat expiré** et **Jours avant expiration** fonctionnent quand même pour lui, alors construisez les critères sur ceux-là. Dans **Configuration → Critères** :

1. Dans le critère « non valide », cliquez sur **Ajouter un filtre**, réglez le nouveau filtre sur **Certificat auto-signé** / **Faux**, et réglez **Condition de correspondance** sur **Tous**. Le critère met toujours le moniteur hors ligne quand le point de terminaison ne répond pas, ou que le certificat est faux d'une autre manière.
2. Ajoutez un critère avec **Certificat expiré** / **Vrai** qui marque le moniteur **Hors ligne** et déclare un incident, et faites-le glisser tout en haut.
3. Dans le critère « bientôt expiré », remplacez **Certificat valide** / **Vrai** par **Certificat expiré** / **Faux**, pour que l'avertissement couvre aussi le certificat auto-signé.

Tant que le certificat est à jour, aucun critère ne correspond et le moniteur affiche son état par défaut, **Opérationnel**.
:::

:::details Le moniteur est hors ligne avec « could not be checked because the endpoint is not reachable »
La sonde n'a pas pu ouvrir de connexion TLS vers l'hôte et le port. Vérifiez le port dans l'URL, et qu'un pare-feu laisse passer les sondes. Un hôte sur un réseau privé a besoin d'une [sonde personnalisée](/docs/probe/custom-probe).
:::

:::details Le statut de révocation du certificat n'a pas pu être vérifié
Quand la sonde ne peut pas obtenir de réponse signée de l'émetteur du certificat, le résumé du moniteur affiche **Statut de révocation** à **Vérification impossible**, et **Problème de vérification de la révocation**, sous **Afficher plus de détails**, indique pourquoi : le certificat n'indique aucun répondeur OCSP ni aucune CRL, l'émetteur n'a pas répondu à temps, ou sa réponse n'a pas pu être vérifiée. Comme dans un navigateur, un tel certificat n'est pas traité comme révoqué, et la sonde repose la question après 5 minutes.

Une [sonde personnalisée](/docs/probe/custom-probe) sans accès à Internet ne peut joindre aucun émetteur. Elle vérifie quand même les certificats : elle attend quelques secondes chaque répondeur qu'elle ne peut pas joindre, environ une fois toutes les 5 minutes. Pour qu'elle arrête de les interroger, réglez `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` sur `false` sur la sonde et redémarrez-la. Pour les sondes qu'un OneUptime auto-hébergé fait tourner, définissez `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` dans `config.env` avec Docker Compose et lancez `npm start`, ou définissez `probes.<name>.certificateRevocationCheckEnabled: false` dans les valeurs du chart Helm et lancez `helm upgrade`.
:::

## Étapes suivantes

:::cards
- [Surveillance de site web](/docs/monitor/website-monitor): Vérifier que le site lui-même répond.
- [Surveillance de domaine](/docs/monitor/domain-monitor): Être averti avant l'expiration de l'enregistrement du domaine.
- [Règles d'escalade](/docs/on-call/escalation-rules): Décider qui est prévenu par les alertes et les incidents.
- [Vue d'ensemble des incidents](/docs/incidents/index): Ce qui se passe une fois que le moniteur en a déclaré un.
:::
