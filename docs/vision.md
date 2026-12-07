# Vision produit — FLX Kernel et FLX OS

## Ambition

Florynx Labs veut construire au Mali un système d’exploitation généraliste en Rust, capable de servir de base à FLX OS : postes de travail, serveurs, systèmes embarqués et appareils modestes. « Linux malien » exprime cette ambition de plateforme; FLX Kernel est un noyau original, pas un dérivé du noyau Linux et ne promet pas son ABI ni sa compatibilité logicielle.

Cette vision est un objectif produit. Aujourd’hui, seul le démarrage UEFI x86_64 du noyau complet est validé sous QEMU. AArch64 n’a qu’un smoke test firmware indépendant; RISC-V n’a que des vérifications isolées. Le support d’une architecture sera annoncé après un démarrage et des tests du noyau complet sur cette architecture.

Les profils matériels ciblés et leur état de validation sont suivis dans la [matrice PC, serveur, mobile, automobile et RISC-V](architecture/device-support-matrix.md). Les téléphones et calculateurs automobiles exigent des ports et pilotes propres aux cartes choisies; ils ne sont pas encore supportés.

## Principes de conception

### Conçu au Mali, utile au-delà

- Développer et documenter depuis le Mali, avec une identité et une gouvernance assumées par Florynx Labs.
- Garder l’architecture indépendante des protocoles de démarrage et des contrôleurs propres à une machine.
- Construire un écosystème capable de fonctionner localement, sans supposer une connexion permanente à des services distants.
- Mesurer les besoins réels des utilisateurs, administrations, développeurs, entreprises et écoles avant de figer les interfaces produit.

### Portable par contrats validés

- Isoler tables CPU, interruptions, timers, mémoire virtuelle et contrôleurs derrière des interfaces d’architecture.
- Ne déclarer un matériel supporté qu’après un chemin de boot complet, des pilotes réels et des tests sur émulateur ou matériel.
- Préserver des backends et configurations explicites plutôt que masquer les différences derrière des fonctions factices.
- Cibles envisagées : x86_64, AArch64 et RISC-V; aucune parité entre elles n’est encore acquise.

### Frugalité mesurée

« Ne rien consommer » est une direction, pas une propriété littérale d’un noyau. La cible est d’offrir un système utile sur du matériel modeste et de limiter le travail au repos. Avant d’annoncer des chiffres, chaque classe d’appareil devra avoir des budgets et mesures reproductibles pour :

- empreinte du noyau au démarrage et mémoire minimale utilisable;
- mémoire par tâche et pic sous charge;
- temps CPU et réveils par seconde au repos;
- latence d’interruption, changement de contexte et appels système;
- énergie consommée au repos et sous charge sur du matériel identifié.

QEMU sert à vérifier le comportement et à comparer des versions sous configuration fixe. Il ne remplace pas des mesures d’énergie ou de performance sur appareils réels. Les benchmarks host ne sont pas des mesures du noyau.

### Rust, sécurité et évolution

- Utiliser Rust `no_std` pour les composants noyau et concentrer le code `unsafe` dans des interfaces courtes, documentées et testées.
- Définir les propriétaires de mémoire, les durées de vie, les droits et les chemins de rollback avant d’ajouter des services complexes.
- Vérifier séparément boot, erreurs, isolation, concurrence, reaping et performance; un build réussi ne suffit pas.
- Introduire pilotes isolés seulement après l’IPC, les capacités, la gestion des interruptions et l’isolation DMA nécessaires.

## Gates de maturité

FLX Kernel pourra passer du prototype à une base de système lorsque ces gates seront satisfaits :

1. **Fondations stables** — mémoire virtuelle complète, fautes de page maîtrisées, cycles de vie processus/tâches, ABI syscall versionnée, politique de sécurité documentée et tests automatisés des chemins de panne.
2. **Performance reproductible** — baselines kernel sur matériel ou émulateur contrôlé, séries suffisantes, distributions et comparaison avant/après sans relâcher les invariants.
3. **Portabilité démontrée** — handoff de boot commun, démarrage du noyau complet sur au moins x86_64 et AArch64, CI de boot pour chaque cible publiée.
4. **Pilotes et isolation** — interfaces stables, gestion des interruptions, DMA/IOMMU lorsque nécessaire, attribution mémoire et test de récupération après erreur.
5. **Système utilisable** — processus isolés, VFS, stockage, réseau, outils de développement, installation et mises à jour maintenues.
6. **Frugalité prouvée** — objectifs matériels publiés et mesures reproductibles de mémoire, CPU et énergie sur chaque classe prise en charge.

Le projet est actuellement au stade **prototype de noyau**, principalement x86_64. Voir [l’état détaillé de l’architecture](architecture.md), [le support multi-architecture](architecture/multiarch-implementation-status.md) et [la roadmap du dépôt](../README.md#architecture-et-prochaines-phases).
