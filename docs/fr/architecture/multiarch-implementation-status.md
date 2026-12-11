# État de l’implémentation multi-architecture FLX Kernel

Ce document définit les critères de clôture du travail multi-architecture. Compiler des primitives Rust ou démarrer un firmware de démonstration ne suffit pas pour déclarer une cible supportée.

## Définitions des statuts

- **Implémenté :** le code appartient au chemin noyau réel et possède une couverture de régression automatisée.
- **Expérimental :** prototype isolé ou bring-up; pas une cible complète supportée.
- **Planifié :** conception présente, mais implémentation et validation runtime absentes.
- **Bloqué :** une dépendance manquante décrite ci-dessous empêche la suite.

## Matrice des cibles

| Capacité | x86_64 UEFI | AArch64 UEFI | RISC-V 64 |
|---|---|---|---|
| Entrée firmware | Implémentée via bootloader API | Smoke UEFI autonome expérimental | Smoke S-mode/OpenSBI autonome expérimental; handoff noyau non intégré |
| Entrée noyau FLX complète | Implémentée | Bloquée par le handoff neutre et la séparation du point d’entrée x86 | Non implémentée; vérification de compilation seulement |
| Console série | COM1 | PL011 dans l’image smoke | Console SBI legacy dans le smoke |
| Exceptions / traps | IDT | Vecteurs EL1, exception contrôlée et handler de timer dans le smoke | Écriture `stvec` seulement; pas de dispatcher |
| Contrôleur d’interruptions | PIC/PIT; fondations IO-APIC/x2APIC sous QEMU | PPI timer du CPU de boot via GICv3 dans le smoke | PLIC et dispatcher de traps non implémentés |
| Timer | PIT | Generic Timer dans le smoke | SBI TIME `set_timer` passe le smoke QEMU; pas de livraison IRQ |
| Mémoire virtuelle | Paging x86_64 | Table TTBR0 4 KiB, flags W^X, map/translate/unmap, ASID et invalidation TLB dans le backend; pas reliés au boot complet ni au handoff allocateur | Planifié (Sv39 absent) |
| Scheduler / contexte | Scaffolding expérimental; pas de scheduler préemptif de production | Non intégré | Non implémenté |
| SMP | Non implémenté | Non implémenté | Non implémenté |

## Blocages techniques

### Boot complet AArch64

Le point d’entrée noyau de production enregistre l’entrée `bootloader_api`; `kernel_main` dépend des tables CPU x86_64, COM1, PIC/PIT, clavier et paging x86. Le smoke UEFI autonome valide le firmware, les vecteurs EL1, l’ASID matériel et le timer/GICv3, mais n’appelle pas le point d’entrée de production. La dernière vérification hors ligne AArch64 (`cargo check --package flx-kernel --target aarch64-unknown-uefi`) échoue avec 53 erreurs de compilation. Elles concernent surtout `main.rs`/l’entrée bootloader réservée à x86, les registres CPU et l’I/O par ports x86, ainsi que les pilotes et systèmes de fichiers qui supposent APIC, PS/2 ou VirtIO block. Certains modules pilote sont déjà sous `cfg`, mais leurs consommateurs et le flux d’initialisation de production ne le sont pas. C’est un blocage d’intégration, pas une liste de pilotes téléphone manquants. Le parseur FDT et la recherche `compatible` sont testés côté hôte, mais ne passent pas par l’entrée noyau de production.

Étapes requises :

1. Garder l’entrée bootloader et l’initialisation x86 derrière `cfg(target_arch = "x86_64")`, puis créer une entrée AArch64 distincte.
2. Relier le contrat `boot::handoff::BootHandoff` aux deux entrées plateforme. L’entrée x86 adapte maintenant la carte UEFI par une vue sans copie, calcule le résumé mémoire depuis la carte normalisée et passe le handoff à l’allocateur commun de frames. Les entrées AArch64/SBI ont encore besoin de leurs adaptateurs firmware. Le contrat transporte régions mémoire, géométrie framebuffer, pointeurs de tables firmware et offset de carte linéaire. Le backend MMU AArch64 possède déjà un arbre 4 KiB et des primitives ASID/TLB; relier ses besoins de frames et direct-map via ce handoff. Le parseur FDT renvoie encore les propriétés brutes et nécessite l’interprétation des cellules address/size.
3. Ajouter une vraie entrée UEFI AArch64 qui construit le handoff depuis les descripteurs mémoire et quitte les services firmware en sécurité.
4. Séparer l’initialisation commune des tables CPU, console, interrupt controller, timer et mémoire propres à l’architecture.
5. Ajouter un test QEMU qui démarre l’image noyau réelle et vérifie un marqueur émis par l’initialisation partagée.

Tant que ces critères ne passent pas, le boot AArch64 complet reste expérimental.

### RISC-V 64

Ne pas ajouter de primitives factices ou sans effet pour faire compiler la cible. Le jalon actuel est un smoke RISC-V isolé; aucun boot complet du noyau RISC-V n’existe. La crate `flx-riscv64-smoke` vérifie les CSR en mode superviseur, `stvec` direct et convention `ecall` SBI v0.2+. Son ELF autonome démarre via OpenSBI sur QEMU `virt`, analyse les plages mémoire réelles du DTB comme description, teste SBI TIME et programme un timer unique. Ces plages ne sont pas transmises à l’allocateur avant retrait des réservations firmware/noyau. Il n’installe ni dispatcher de traps ni interruption timer, et n’est pas relié au point d’entrée production ou au backend commun `CpuArchitecture`.

Contrat de bring-up :

1. OpenSBI v0.2+ passe en S-mode avec hart ID dans `a0` et pointeur Device Tree dans `a1`.
2. Garder les interruptions S-mode masquées tant qu’un handler `stvec` valable et le routage n’existent pas.
3. Utiliser SBI TIME au premier stade timer; ne pas supposer un accès direct CLINT depuis S-mode.
4. Implémenter et valider le PLIC de QEMU `virt` avant de revendiquer les IRQ externes.
5. Ajouter Sv39 réel et un handoff neutre avant le build production de cette cible.

La smoke autonome ne démarre pas le noyau complet, n’installe pas de dispatcher, ne configure pas le PLIC et n’active pas Sv39. Ne pas la qualifier de cible prête au boot tant que ces contrôles runtime ne passent pas.

## Correspondance des issues

- **#27 :** clôturée pour le smoke UEFI AArch64 première étape seulement; le boot complet reste bloqué par le handoff et la séparation d’entrée.
- **#29 :** clôturée pour le smoke Generic Timer/GICv3; l’intégration au dispatcher production reste à faire.
- **#30 :** primitives S-mode/SBI et smoke OpenSBI QEMU seulement; PLIC, traps, Sv39 et boot du noyau restent ouverts.
- **#31 :** protocole benchmark écrit; mesures kernel reproductibles requises.
- **#39 :** architecture monolithique hybride et frontières documentées; jalons d’implémentation encore ouverts.

## Règle de publication

Ne jamais annoncer une architecture comme supportée sur la seule base d’un `cargo check`, d’un smoke firmware autonome ou d’un test de primitives source. Publier l’image exacte, la configuration émulateur, le firmware, les marqueurs série et le résultat CI pour chaque affirmation de support.
