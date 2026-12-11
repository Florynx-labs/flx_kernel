# Vision produit — FLX Kernel et FLX OS

## Ambition

Florynx Labs vise la création au Mali d’un système d’exploitation généraliste en Rust, fondation de FLX OS : postes de travail, serveurs, systèmes embarqués et appareils modestes. « Linux malien » exprime cette ambition de plateforme. FLX Kernel est un noyau original, non dérivé du noyau Linux, et ne promet ni son ABI ni la compatibilité avec ses logiciels.

C’est un objectif produit. Aujourd’hui, seul le démarrage UEFI du noyau complet x86_64 est validé sous QEMU. AArch64 dispose d’un smoke test firmware indépendant et RISC-V de vérifications isolées. Le support d’une architecture ne sera annoncé qu’après le démarrage et les tests du noyau complet sur cette architecture.

Les profils visés et leur validation figurent dans la [matrice PC, serveur, mobile, automobile et RISC-V](../architecture/device-support-matrix.md). Les téléphones et calculateurs automobiles nécessitent des ports et pilotes propres aux cartes choisies; ils ne sont pas supportés aujourd’hui.

## Principes de conception

### Conçu au Mali, utile au-delà

- Développer et documenter depuis le Mali, avec une gouvernance assumée par Florynx Labs.
- Garder l’architecture indépendante des protocoles de boot et contrôleurs propres à chaque machine.
- Construire un écosystème utilisable localement sans connexion permanente à des services distants.
- Comprendre les besoins des utilisateurs, administrations, développeurs, entreprises et écoles avant de figer les interfaces produit.

### Portabilité par des contrats validés

- Isoler l’état CPU, interruptions, timers, mémoire virtuelle et contrôleurs derrière des interfaces d’architecture.
- Déclarer un matériel supporté seulement après un boot complet, des pilotes réels et des tests sur émulateur ou matériel.
- Garder les backends et configurations explicites au lieu de masquer les différences derrière des fonctions factices.
- Cibles envisagées : x86_64, AArch64 et RISC-V; aucune parité fonctionnelle n’est acquise.

### Sobriété mesurée

« Ne rien consommer » est une direction, pas une propriété littérale d’un noyau. L’objectif est de fournir un système utile sur du matériel modeste en limitant le travail au repos. Avant de publier des chiffres, chaque classe d’appareil devra avoir des budgets et mesures reproductibles pour :

- empreinte du noyau au démarrage et mémoire minimale utilisable;
- mémoire par tâche et pic sous charge;
- temps CPU au repos et réveils par seconde;
- latence des interruptions, changements de contexte et appels système;
- énergie au repos et en charge sur du matériel identifié.

QEMU vérifie le comportement et compare les versions sous une configuration fixe. Il ne remplace pas les mesures d’énergie ou de performance sur des appareils réels. Les benchmarks exécutés sur l’hôte ne mesurent pas le noyau.

### Rust, sécurité et évolution

- Utiliser Rust `no_std` pour le noyau et concentrer `unsafe` dans des interfaces courtes, documentées et testées.
- Définir propriété mémoire, durées de vie, permissions et procédures de rollback avant d’ajouter des services complexes.
- Vérifier séparément boot, erreurs, isolation, concurrence, reaping des tâches et performance; compiler avec succès ne suffit pas.
- Ajouter des pilotes isolés seulement après l’IPC, les capacités, la gestion des interruptions et l’isolation DMA nécessaires.

## Critères de maturité

FLX Kernel pourra passer du prototype à une fondation système lorsque ces critères seront remplis :

1. **Fondations stables** — mémoire virtuelle complète, fautes de page maîtrisées, cycles de vie processus/tâches, ABI syscall versionnée, politique de sécurité documentée et couverture automatisée des chemins d’échec.
2. **Performance reproductible** — mesures de référence sur matériel identifié ou émulateur contrôlé, échantillons suffisants, distributions et comparaisons avant/après sans relâcher les invariants.
3. **Portabilité démontrée** — handoff de boot commun, démarrage du noyau complet sur au moins x86_64 et AArch64, CI de démarrage pour chaque cible publiée.
4. **Pilotes et isolation** — interfaces stables, gestion des interruptions, DMA/IOMMU lorsque nécessaire, attribution mémoire et tests de récupération.
5. **Système utilisable** — processus isolés, VFS, stockage, réseau, outils de développement, installation et mises à jour maintenues.
6. **Sobriété prouvée** — cibles matérielles publiées et mesures reproductibles de mémoire, CPU et énergie pour chaque classe supportée.

Le projet est actuellement au stade **prototype de noyau**, principalement x86_64. Voir l’[état de l’architecture](../architecture.md), l’[état multi-architecture](../architecture/multiarch-implementation-status.md) et la [roadmap du dépôt](../../README.md#architecture-and-next-phases).
