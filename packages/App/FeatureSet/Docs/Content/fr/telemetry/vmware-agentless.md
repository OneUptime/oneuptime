# VMware sans agent

Surveillez un vCenter Server, ou un hôte ESXi autonome, sans rien installer : saisissez dans OneUptime l'adresse de vCenter et un compte en lecture seule, choisissez la sonde qui peut le joindre, et la sonde collecte les mêmes données que l'[agent VMware](/docs/telemetry/vmware). Il n'y a aucun agent à installer, à mettre à jour ou à maintenir en marche, et aucune machine dédiée à provisionner.

:::cards
- [Avant de commencer](#avant-de-commencer) : Une sonde qui joint vCenter, et un compte en lecture seule.
- [Connecter un vCenter](#connecter-un-vcenter) : Quatre champs, un test et un nom.
- [Dépannage](#dépannage) : Ce que signifie chaque message et ce qui le corrige.
:::

## Fonctionnement

```mermaid
flowchart TB
    OU["OneUptime"] -->|"collecter<br/>maintenant,<br/>toutes les<br/>quelques<br/>minutes"| P["Votre sonde"]
    P -->|"HTTPS 443, API<br/>vSphere en<br/>lecture seule"| VC["vCenter Server<br/>ou hôte ESXi"]
    P -->|"métriques,<br/>comme l'agent<br/>VMware<br/>les envoie"| OU
    OU --> V["Pages VMware,<br/>moniteurs, alertes et IA"]
```

Toutes les quelques minutes, la sonde se connecte à vCenter avec le compte que vous avez enregistré, lit l'inventaire, les compteurs de performance et les statistiques vSAN, et les envoie à OneUptime. Elles arrivent exactement comme celles de l'agent VMware : chaque page VMware, chaque [moniteur VMware](/docs/monitor/vmware-monitor), chaque modèle d'alerte et OneUptime AI les lisent de la même façon. La sonde conserve sa session vCenter entre deux collectes, pour que le journal des événements de vCenter ne se remplisse pas de connexions.

## Sonde ou agent ?

| | Une sonde (cette page) | L'agent VMware |
|---|---|---|
| Ce que vous exécutez | Une sonde que vous exécutez déjà, ou une nouvelle | L'agent, sur une machine dédiée |
| Où le compte est conservé | Chiffré dans OneUptime, envoyé uniquement à la sonde | Dans le fichier `.env` de l'agent |
| Ce qu'il doit joindre | vCenter sur TCP 443, depuis la sonde | vCenter sur TCP 443, depuis l'agent |
| Plus grand vCenter | Environ 48 Mio de métriques par collecte | Aucune limite |
| Syslog ESXi et l'agent IA | Non inclus | Inclus |
| Si un swap est en cours sur une VM | Les débits de swap propres à vSphere (`mem.swapoutRate`, `mem.swapinRate`) | Calculé à partir de l'évolution de sa mémoire en swap entre deux rapports |
| Problèmes signalés par vCenter | Chacun par son nom, alarmes et problèmes de configuration | Combien d'alarmes a chaque hôte et chaque datastore |

Les deux envoient les mêmes données, et une sonde y ajoute les débits de swap propres à vSphere, que le collecteur de l'agent ne peut pas lire : voir [Mémoire en swap ne veut pas dire swap en cours](/docs/telemetry/vmware#mémoire-en-swap-ne-veut-pas-dire-swap-en-cours). Une sonde nomme aussi les alarmes et les problèmes de configuration que vCenter signale, là où l'agent ne fait que compter les alarmes : voir [Problèmes signalés par vCenter](/docs/telemetry/vmware#problèmes-signalés-par-vcenter). Vous pouvez passer un vCenter de l'un à l'autre à tout moment, depuis sa page **Paramètres**.

## Avant de commencer

- **Une sonde qui peut joindre vCenter sur TCP 443.** C'est généralement une [sonde personnalisée](/docs/probe/custom-probe) dans le réseau de vCenter. Sur OneUptime Cloud, les sondes partagées ne reçoivent jamais de mot de passe vCenter : ajoutez donc une sonde à vous. Sur une instance auto-hébergée, les sondes propres à l'instance peuvent aussi collecter.
- **Un utilisateur vSphere doté du rôle Read-Only** sur l'objet vCenter de plus haut niveau, avec **Propagate to children** coché. Suivez [Créer l'utilisateur vSphere en lecture seule](/docs/telemetry/vmware#créer-lutilisateur-vsphere-en-lecture-seule) : c'est le même compte que celui de l'agent.

> [!IMPORTANT]
> Sans **Propagate to children**, l'utilisateur se connecte mais ne voit rien, et la sonde indique que le compte ne peut pas lire l'inventaire de vCenter.

## Connecter un vCenter

:::steps
### Ouvrir les vCenter
Dans OneUptime, ouvrez **VMware → Tous les vCenter** et cliquez sur **Connecter vCenter**.

### Saisir l'adresse et le compte
Saisissez l'adresse à laquelle vous ouvrez le vSphere Client, comme `https://vcsa.example.com`, le nom d'utilisateur avec son domaine, comme `oneuptime@vsphere.local`, et son mot de passe. Choisissez la sonde qui joint vCenter.

### Tester la connexion
À l'étape suivante, cliquez sur **Tester la connexion**. La sonde se connecte, lit ce que le compte peut voir puis se déconnecte, et le résultat indique combien de centres de données, de clusters, d'hôtes, de machines virtuelles et de datastores elle a trouvés.

### Approuver le certificat de vCenter
Par défaut, vCenter utilise un certificat de sa propre autorité, auquel la sonde ne fait pas confiance. Le test affiche alors le certificat : comparez son empreinte à celle de vCenter, puis cliquez sur **Approuver ce certificat**.

### Le nommer et le connecter
Le nom est par défaut le nom d'hôte de vCenter. Cliquez sur **Connecter vCenter** pour enregistrer, et la page du vCenter s'ouvre.
:::

La **Vue d'ensemble** du vCenter affiche une carte **Collecte des données**. Elle indique **Vérification** jusqu'à la première collecte, qui démarre dans la minute, puis **Collecte en cours**, et l'inventaire se remplit.

Si aucune sonde ne vient pour le vCenter pendant 20 minutes, parce qu'elle est hors ligne ou trop ancienne, la carte indique **Pas de collecte** et le précise, quel qu'ait été le résultat de la dernière collecte. Lorsqu'aucune sonde ne peut collecter le vCenter, elle indique tout de suite **Pas de collecte**, avec la raison et ce qu'il faut changer : aucun mot de passe n'est enregistré, l'adresse ou le nom d'utilisateur de vCenter manque, aucune sonde n'est choisie pour le collecter, sa sonde ne peut pas le collecter (une sonde partagée sur OneUptime Cloud, ou celle d'un autre projet), ou sa sonde est déconnectée. **Prochaine collecte** donne l'heure à laquelle une sonde le collecte la prochaine fois, **Prévu maintenant** tant qu'il en attend une, **En retard** dès qu'aucune n'est venue pendant 20 minutes, et **Non planifié** tant qu'aucune sonde ne peut le collecter. Un vCenter archivé est toujours collecté.

## Certificats

La sonde ne saute jamais la vérification des certificats. Chaque connexion effectue une poignée de main TLS complète, puis :

- si aucun certificat n'est approuvé, le certificat de vCenter doit provenir d'une autorité à laquelle la machine de la sonde fait confiance, pour l'adresse saisie ;
- si un certificat est approuvé, vCenter doit présenter exactement ce certificat, identifié par son empreinte SHA-256. Rien d'autre n'est accepté, pas même un certificat publiquement reconnu.

Pour vérifier une empreinte, ouvrez le vSphere Client dans **Administration → Certificates → Certificate Management**, ou exécutez `openssl s_client -connect vcsa.example.com:443 </dev/null | openssl x509 -noout -fingerprint -sha256` depuis la machine de la sonde.

Lorsque le certificat de vCenter est renouvelé, la collecte s'arrête avec **Le certificat de vCenter a changé** et le nouveau certificat est affiché. Rien n'est envoyé à vCenter tant que vous ne l'avez pas approuvé, depuis la page **Vue d'ensemble** ou **Paramètres** du vCenter.

## Le mot de passe enregistré

Le mot de passe est chiffré et en écriture seule : personne ne peut le relire, et l'API ne le renvoie jamais. Il est envoyé uniquement à la sonde qui collecte le vCenter, qui le garde en mémoire.

Un mot de passe enregistré n'est jamais envoyé qu'à l'adresse, par la sonde et au certificat pour lesquels il a été saisi. Modifier l'adresse, la sonde ou le certificat approuvé redemande le mot de passe : ainsi, personne qui peut modifier le vCenter ne peut l'envoyer ailleurs. Approuver le certificat que la sonde a trouvé à l'adresse enregistrée le conserve.

## Passer de l'agent à une sonde

Ouvrez la page **Paramètres** du vCenter. Sa carte **Collecte des données** propose **Collecter avec une sonde** pour un vCenter que l'agent envoie, et **Utiliser l'agent VMware** pour un vCenter qu'une sonde collecte. Passer à l'agent oublie le mot de passe enregistré.

> [!TIP]
> Arrêtez l'agent VMware dès que la première collecte par la sonde réussit. À partir de là, OneUptime écarte les métriques que l'agent envoie encore pour le vCenter, si bien qu'aucune n'arrive deux fois, et le fil du vCenter le signale une fois par jour tant qu'elles continuent d'arriver.

## Référence

| Paramètre | Par défaut | Remarques |
|---|---|---|
| Collecter toutes les | 2 minutes | De 1 à 60 minutes. Collectez un grand vCenter moins souvent pour le ménager. Un vCenter collecté moins souvent que toutes les 5 minutes ne passe à **Déconnecté** que lorsque deux collectes de suite manquent, et non après 15 minutes, et son moniteur [vCenter Stopped Reporting](/docs/monitor/vmware-monitor) attend aussi longtemps. |
| Collectes simultanées | 4 par sonde | Une collecte plus lente que son intervalle est sautée, jamais empilée. |
| Plus grande collecte | Environ 48 Mio | Les vCenter plus grands nécessitent l'agent VMware. |
| Test de connexion | 90 secondes pour démarrer | Un test qu'aucune sonde ne prend en charge à temps, ou qui dure plus de 2 minutes, est déclaré en échec. |

## Dépannage

:::details Le certificat de vCenter n'est pas approuvé
vCenter présente un certificat de sa propre autorité. Comparez l'empreinte affichée au certificat de vCenter, puis cliquez sur **Approuver ce certificat**.
:::

:::details vCenter a refusé la connexion
Utilisez le nom d'utilisateur complet avec son domaine, comme `oneuptime@vsphere.local`, et vérifiez le mot de passe et que le compte n'est pas verrouillé. Modifiez-les avec **Modifier la connexion** sur la page **Paramètres** du vCenter.
:::

:::details L'utilisateur ne peut pas lire l'inventaire de vCenter
Attribuez à l'utilisateur le rôle Read-Only sur l'objet vCenter de plus haut niveau, avec **Propagate to children** coché.
:::

:::details La sonde n'obtient aucune réponse de vCenter
Le réseau de la sonde ne peut pas joindre vCenter sur TCP 443. Autorisez ce trafic dans le pare-feu, ou choisissez une sonde dans le réseau de vCenter.
:::

:::details La sonde n'a pas pris cela en charge
La sonde est hors ligne, ou exécute une version de OneUptime antérieure à la collecte VMware. Vérifiez qu'elle est connectée dans le tableau **Sondes personnalisées**, et mettez-la à jour.
:::

:::details Ce vCenter est trop grand pour être collecté par une sonde
Ses métriques dépassent la taille d'un envoi d'une sonde. Utilisez l'[agent VMware](/docs/telemetry/vmware) pour ce vCenter.
:::

## Étapes suivantes

:::cards
- [Moniteur VMware](/docs/monitor/vmware-monitor) : Alertes sur les hôtes, les machines virtuelles, les datastores et les clusters.
- [Sonde personnalisée](/docs/probe/custom-probe) : Exécuter une sonde dans le réseau de vCenter.
- [Agent VMware](/docs/telemetry/vmware) : Collecter un vCenter avec l'agent à la place.
:::
