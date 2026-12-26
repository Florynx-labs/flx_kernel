# Architecture monolithique multi-architecture — FLX Kernel

État : orientation d’implémentation proposée. Branche cible : `feat/monolithic-multiarch-vibeos-port`.

## Objectif

Faire évoluer FLX Kernel vers un noyau Rust monolithique multi-architecture : x86_64 (base existante à préserver), AArch64/ARM64 (à amener au rang de cible principale, avec vibeOS comme source d’implémentation auditée) et RISC-V 64 (backend expérimental à faire progresser). Il s’agit d’un seul noyau avec plusieurs backends, pas de trois noyaux ni d’un micro-noyau. Les services centraux et pilotes nécessaires s’exécutent en mode noyau; services système, shell et bureau restent en espace utilisateur.

## Règles de portage vibeOS

Le code ARM64 de vibeOS est une source d’implémentation, pas une simple inspiration. Porter les mécanismes utiles vers les modules FLX propres à l’architecture, sans déplacer les registres, MMU ou interruptions ARM dans le code commun. Pour chaque composant : consigner chemin source, commit, licence et fichiers dans `docs/THIRD_PARTY_NOTICES.md`; conserver les avis de copyright/licence requis; adapter aux contrats FLX; vérifier le comportement sur QEMU avant de déclarer le port terminé.

Ne pas intégrer la cryptographie de vibeOS en production sans audit indépendant : l’amont précise qu’elle n’est pas auditée. Une réussite QEMU ne prouve pas le fonctionnement sur matériel physique.

## Frontières d’architecture

Les services communs incluent allocateur de frames, buddy/slab, modèle d’espace d’adressage, processus et ordonnanceur, objets/handles, IPC, synchronisation, VFS, stockage, réseau, appels système, diagnostics et benchmarks. Ils ne contiennent ni instructions privilégiées ni disposition de registres propre à un CPU.

Les backends `arch/<arch>` possèdent le démarrage, niveaux d’exception, tables de pages, TLB/shootdowns, contrôleur d’interruptions, timers, identification et initialisation CPU, changement de contexte, traps/syscalls, barrières/cache, SMP/IPI et veille. Une abstraction n’est exposée que si tous les backends la réalisent correctement; aucune méthode vide ne doit faire croire qu’une fonction existe.

```text
flx_kernel/
├── boot/{uefi,x86_64,aarch64,riscv64}/
├── kernel/src/{core,arch,hal,mm,sched,process,object,ipc,sync,interrupt,drivers,storage,net,security,syscall}/
├── libs/   # bibliothèques no_std partagées
├── user/   # init, services, shell, utilitaires, bureau
└── tools/  # outils hôte, bancs et images
```

Les noms peuvent s’aligner sur l’arborescence présente; les frontières et responsabilités sont prioritaires.

## Parité visée

| Sous-système | x86_64 | AArch64 | RISC-V 64 |
|---|---|---|---|
| Démarrage | UEFI existant à stabiliser | Entrée/DTB, QEMU virt | SBI; UEFI plus tard |
| Mémoire physique | Bitmap existant, buddy à évaluer | Découverte des frames et intégration buddy | Après fiabilisation SBI |
| Mémoire virtuelle | Tables existantes, W^X, shootdowns | Tables ARM et maintenance TLB | Sv39/Sv48 |
| Ordonnanceur/SMP | Évoluer au-delà du round-robin mono-cœur | PSCI/IPI, files par CPU | SBI HSM/IPI |
| Processus | Achever Ring 3 et changement de contexte | EL0 et changement de contexte | U-mode |
| Interruptions | APIC et HPET/PIT | GICv2/v3 et timer générique | PLIC/AIA et timer SBI |
| Pilotes | PCI, PS/2, VirtIO | DTB, MMIO, VirtIO | DTB, MMIO, VirtIO |
| VFS/réseau | Services communs | Services communs | Services communs |

La parité porte sur le service et son contrat, pas sur l’identité du code de registres.

## Priorités d’implémentation

1. Démarrage ARM64, vecteurs, GIC, timer, PSCI et découverte DTB.
2. MMU/tables ARM64, permissions, cache et TLB.
3. SMP et initialisation par CPU.
4. Ordonnanceur : files par CPU, équité vruntime, vol de travail et idle sans ticks.
5. Buddy/slab par CPU.
6. Processus, threads, handles/droits, mémoire et canaux.
7. VirtIO, stockage et réseau.
8. VFS et système à copie sur écriture après tests de cohérence et récupération.

Le code ARM reste dans le backend ARM; les algorithmes ne deviennent communs qu’après examen des invariants et dépendances.

## Critères d’ingénierie

- Ne pas régresser le démarrage UEFI x86_64.
- Avoir une cible et un smoke QEMU explicites par architecture; aucune fausse réussite CI si QEMU manque.
- Tester allocateurs, mapping/unmapping, W^X, shootdowns, équité, courses de réveil, droits des handles et récupération après panne.
- Tester SMP à 1, 2, 4 et 8 CPU virtuels lorsque possible.
- Localiser et documenter le code unsafe; distinguer succès QEMU et validation matérielle.
- Ne pas intégrer de grand sous-système sans démarrage et matrice de régression cible.

## Séquence de travail

1. Stabiliser CI et obtenir une base x86_64 reproductible.
2. Maintenir la carte vibeOS→FLX et la provenance/licence fichier par fichier.
3. Compléter le chemin AArch64 : entrée, DTB, UART, vecteurs, GIC, timer, MMU, console.
4. Porter buddy/slab derrière les interfaces communes; comparer aux performances bitmap/heap.
5. Développer le scheduler SMP et les backends de contexte/IPI/timer en x86_64 et AArch64.
6. Amener RISC-V aux mêmes contrats après fiabilisation de son démarrage/CI.

Ce document décrit une direction et un plan, pas une déclaration que toutes les fonctions sont terminées.

## Avancement et bloqueurs connus

Les primitives AArch64 adaptées comprennent CPU, MMU/ASID/TLB, contexte AAPCS64, FP/SIMD, PSCI et GICv2 à bases mappées. La cible smoke compile les vrais modules. x86_64 détecte les capacités CPUID/XCR0; la détection AVX/AMX ne signifie pas que l’ordonnanceur FXSAVE les prend en charge.

- `kernel/src/main.rs` et le transfert du chargeur restent x86_64/`bootloader_api`. Le smoke AArch64 UEFI est une image de première étape, pas le démarrage complet de production.
- L’arbre TTBR0 AArch64 4 KiB map/translate/unmap, récupère les tables intermédiaires et vérifie W^X. Il n’est pas relié à la carte mémoire firmware ni au cycle de vie des processus. TTBR1 et la carte directe de production manquent.
- L’allocateur bitmap commun reste en place; buddy/slab ne sont ni migrés ni benchmarkés.
- Contexte et FP/SIMD ne sont pas intégrés à un scheduler SMP; propriété FP et migration des tâches restent à traiter.
- GICv2 n’est pas sélectionné par découverte DTB; GICv3 reste spécifique à QEMU virt.
- Le démarrage SMP exige encore piles, données par CPU, maintenance cache et rendez-vous du scheduler.

Ne pas déclarer la prise en charge matérielle ARM64 complète avant l’entrée de production, l’intégration MMU, SMP et le démarrage QEMU complet.
