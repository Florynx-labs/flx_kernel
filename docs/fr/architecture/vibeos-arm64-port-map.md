# Carte de portage ARM64 de vibeOS — FLX Kernel

Source amont : https://github.com/DimitriFourny/vibeOS  
Révision auditée : `95012b38d239eb24bb902412b7308bf8873d0edc`  
Licence : MIT; voir [les avis tiers](../THIRD_PARTY_NOTICES.md).

Cette carte décrit le portage fichier par fichier; elle ne signifie pas que tous les composants amont sont intégrés.

## Base FLX

FLX possède des contrats dans `kernel/src/arch/interface.rs`, une sélection de cible dans `kernel/src/arch/mod.rs`, des primitives AArch64 d’exceptions/GIC/timer et des modules partagés de frames, paging, heap et scheduler. Étendre ces bases plutôt que tout remplacer.

## Carte de portage

| Source vibeOS | Destination FLX | Stratégie |
|---|---|---|
| `arch/aarch64/cpu.rs` | `arch/aarch64/cpu_ext.rs` | Adapter registres et détection; conserver contrats HAL et sûreté FLX. |
| `arch/aarch64/boot.rs` | Adaptateur de démarrage ARM64 | Porter après confirmation des contrats UEFI/QEMU, préserver x86. |
| `arch/aarch64/exceptions.rs` | Exceptions AArch64 existantes | Comparer trames et dispatch, revue ABI avant fusion. |
| `arch/aarch64/context.rs` | Backend de contexte AArch64 | Définir ABI de thread et politique FPU d’abord. |
| `arch/aarch64/mmu.rs` | Backend de tables de pages | FLX a un arbre TTBR0 4 KiB, MAIR/TCR, W^X, ASID et TLBI local. Intégrer propriété des tables/ASID au démarrage et aux processus; ne pas partager les PTE x86. |
| `arch/aarch64/gic/*` | Backend GIC FLX | Porter GICv2/v3 découvert par DTB; supprimer les adresses QEMU fixes après l’intégration MMIO. |
| `arch/aarch64/timer.rs` | Backend timer FLX | Adopter échéances/tickless après définition du contrat commun de scheduler. |
| `arch/aarch64/psci.rs` | Backend SMP/énergie | Adapter conduit PSCI au parseur firmware/DTB FLX. |
| `mm/buddy.rs` | Allocateur physique partagé | Comparer à l’allocateur bitmap et aux benchmarks avant migration. |
| `mm/heap.rs` | Heap commun | Évaluer slab par CPU et extension d’arenas sans casser les invariants. |
| `sched/*` | Politique d’ordonnancement | Évaluer files par CPU, vruntime, work stealing; garder le changement de contexte arch-spécifique. |
| `sync/*` | Synchronisation commune | Revoir ordre des verrous, masquage IRQ et ordre mémoire. |

## Éléments implémentés sur cette branche

- `cpu_ext.rs` : IRQ save/restore, TPIDR_EL1, sondes DIT/PAN, ligne de cache, barrières, WFI.
- `mmu.rs` : détection d’adresses physiques/ASID, TCR/MAIR 4 KiB et 48 bits, racine TTBR, WXN, TLBI local, gestion validée des ASID, arbre TTBR0 possédé avec map/translate/unmap et récupération. Le smoke UEFI exerce l’ASID matériel. LPA2 52 bits est refusé avant implémentation des descripteurs.
- `context.rs` : changement de contexte AAPCS64 et trampoline de thread.
- `fpu.rs` : détection FP/ASIMD, accès CPACR_EL1, sauvegarde/restauration 528 octets V/FPCR/FPSR. Intégration scheduler et politique soft-float restent requises.
- `psci.rs` : conduit HVC/SMC, version PSCI, CPU_ON et alimentation système; `boot/aarch64.rs` adapte le nœud DTB PSCI validé.
- `gicv2.rs` : distributeur/interface CPU GICv2 sur bases mappées.
- `gic.rs` reste le chemin GICv3 QEMU virt avec bases MMIO fixes, sans découverte DTB générique.

## Ordre d’intégration

1. Compilation croisée ARM64 et CI de démarrage QEMU reproductibles.
2. Contrats CPU et entrée/sortie des exceptions.
3. Parsing DTB et découverte firmware avant MMIO dynamique GIC/PSCI.
4. Tables MMU ARM64, W^X et maintenance TLB locale/distante.
5. Timer, dispatch d’interruptions, CPU SMP secondaires.
6. Données par CPU et changement de contexte.
7. Benchmarks buddy/slab et scheduler avant remplacement des politiques.
8. VirtIO/stockage/réseau après définition des contrats DMA/cohérence cache.

## Piste x86_64 parallèle

Préserver démarrage UEFI et paging quatre niveaux; garder GDT/IDT/APIC/ACPI/MSR dans `arch/x86_64`. Améliorer scheduler et mémoire via interfaces partagées; conserver bitmap jusqu’à preuve benchmark d’un gain buddy/slab. Couvrir W^X, propriété des tables, TLBI, fragmentation, équité et SMP.

## Critères d’intégration

- Aucun registre ou format de descripteur arch-spécifique dans les services communs.
- La CI signale l’absence de QEMU/cible; un test ignoré n’est pas une réussite.
- Vérifier compilation et démarrage x86_64/AArch64; RISC-V reste explicitement expérimental avant contrats équivalents.
- Rapporter séparément validation QEMU et validation matérielle.
- Ne pas annoncer SMP, UEFI, GICv2/v3 ou support matériel sans vérification correspondante.
