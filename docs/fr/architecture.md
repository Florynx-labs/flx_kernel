# Architecture de FLX Kernel

FLX Kernel est un noyau Rust `no_std` développé par Florynx Labs. C’est un prototype précoce pour un futur FLX OS généraliste, conçu au Mali avec des objectifs de portabilité et de sobriété. Les limites normatives, règles de concurrence, politique DMA et jalons figurent dans la [conception du noyau hybride](../design/hybrid-kernel-architecture.md).

## Architecture actuellement exécutée

Le diagramme détaillé de dépendances est conservé dans la [référence anglaise](../architecture.md#implemented-architecture-schema). Aujourd’hui, le chemin de production démarre par UEFI x86_64, adapte les informations boot, initialise l’allocateur, le heap, les tables de pages, les logs série/framebuffer, les pilotes PCI/VirtIO, les interruptions et un scheduler mono-cœur. Les images AArch64 et RISC-V sont des smoke tests séparés, pas des boots du noyau complet.

| Sous-système | État | Limites principales |
|---|---|---|
| Boot UEFI x86_64 | Implémenté | QEMU/OVMF validé en CI. |
| Console série/framebuffer | Implémentée | COM1 et framebuffer UEFI; console logicielle. |
| Interruptions x86_64 | Fondations | ACPI MADT, IO-APIC, x2APIC, PIT et événements PS/2 passent des validations QEMU. Pas de MSI ni SMP. |
| Allocateur de frames / heap | Fondations | Bitmap à suivi de propriété; heap statique puis croissance bornée. |
| PCI, stockage, réseau | Premiers pilotes x86_64 | VirtIO RNG/block/net jusqu’à quatre instances avec DMA indépendant; FAT16 lecture seule; ARP/IPv4/UDP bornés. Pas de DHCP, sockets, GPT, IOMMU ni FS inscriptible. |
| VirtIO-GPU | 2D QEMU expérimental | File moderne, backing 1280×800, `fill_rect`, découverte scanout et région source 800×600. Pas de surfaces multiples ni pilotes natifs. |
| Mémoire virtuelle | Fondations x86_64 | Inspection et map/unmap de pages 4 KiB; pas un système VM complet. |
| Processus Ring 3 | Démonstration | Un ELF et syscall `write`; pas d’ordonnancement user ni cycle de vie processus complet. |
| Scheduler | Expérimental | Politique round-robin et préemption mono-cœur x86_64; pas SMP ni ordonnancement processus. |
| Backend AArch64 | Expérimental | Vecteurs EL1, ASID, timer/GICv3 dans smoke; arbre TTBR0 4 KiB présent mais pas relié au boot complet. |
| Backend RISC-V | Primitives expérimentales | Smoke S-mode/SBI TIME; pas de traps, PLIC, Sv39 ni boot complet. |
| VFS, IPC de production, capacités, SMP, IOMMU | Non implémentés | Jalons de roadmap seulement. |

## Politique de support

- x86_64 est la seule cible où le noyau FLX complet démarre sous QEMU aujourd’hui.
- Un smoke UEFI AArch64 valide exceptions, ASID et timer, mais n’établit pas le support du noyau complet.
- RISC-V reste expérimental jusqu’à l’existence de points d’entrée, exceptions, timers et tests QEMU propres à l’architecture.
- Le code de politique générique ne doit pas exécuter directement des instructions privilégiées propres à une architecture.
- Une opération non prise en charge doit échouer explicitement; ne pas la remplacer par un no-op.

## Ordre de travail

1. Maintenir boot x86_64, paging, Ring 3 et CI.
2. Compléter le HAL et transformer le bring-up AArch64 en boot UEFI du noyau complet.
3. Intégrer exceptions, Generic Timer et GIC au noyau de production.
4. Terminer les cycles de vie des tâches et la propriété des address spaces avant SMP.
5. Ajouter syscall versionné et IPC protégé par capacités.
6. Ajouter VFS, stockage, réseau et modèle de pilotes borné.
7. Intégrer RISC-V seulement avec un boot autonome validé.
8. Mesurer les performances de façon reproductible avant toute optimisation.
