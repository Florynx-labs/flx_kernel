# FLX Kernel : architecture monolithique hybride

**Statut :** décision d’architecture et plan d’implémentation par étapes  
**Périmètre :** architecture noyau; ne signifie pas que chaque sous-système décrit existe.

## 1. Décision d’architecture

FLX Kernel est un **noyau monolithique, composé de sous-systèmes internes modulaires, avec isolation sélective en espace utilisateur**.

Le cœur privilégié possède les primitives sensibles à la latence et à la sécurité : entrée CPU/interruptions, scheduler, mémoire virtuelle et physique, dispatch des appels système, cœur IPC, coordination VFS et application des capacités. Les sous-systèmes ont des interfaces et propriétaires explicites. Les composants pouvant bénéficier de redémarrage ou d’isolation de panne pourront devenir services ou pilotes utilisateur quand IPC réel, isolation mémoire, vérification des capacités et isolation périphérique seront disponibles.

Ce n’est pas une réécriture microkernel, ni une permission de construire un monolithe sans structure.

## 2. Couches visées

```text
Applications utilisateur
        |
ABI syscall versionnée + handles/capacités
        |
Services utilisateur et pilotes isolés (optionnels)
        |             queues mémoire partagée + IPC validé
        +---------------------+
                              |
+------------------------------------------------------+
|                 Cœur noyau privilégié                |
| scheduler | VM | entrée syscall | cœur IPC | cœur VFS|
| capacités | timers | dispatch des interruptions      |
+------------------------------------------------------+
        | interfaces internes stables
+------------------------------------------------------+
| Pilotes et backends architecture                     |
| x86_64 | AArch64 | RISC-V (expérimental/planifié)      |
+------------------------------------------------------+
        |
Firmware / matériel
```

## 3. Frontières des sous-systèmes

### 3.1 HAL architecture

La façade CPU se trouve dans `kernel/src/arch`. Le code de boot commun doit utiliser ses fonctions d’interruptions, halt, espace d’adresses, TLB et initialisation CPU plutôt que d’appeler directement un backend. Les erreurs d’installation CPU sont typées afin qu’un niveau privilégié ou vecteur invalide ne soit pas signalé comme réussite.

Instructions privilégiées, registres, exceptions, contrôleurs d’interruptions, timers, changement de contexte et activation des espaces d’adresses appartiennent à `kernel/src/arch/<arch>/`. Une capacité ne doit pas paraître disponible si la cible ne l’implémente pas réellement. Une compilation seule ne prouve pas un boot.

État actuel :
- **Implémenté :** contrôles CPU x86_64, GDT/TSS, IDT, dispatch exceptions/IRQ, entrée syscall et boot UEFI.
- **Expérimental :** image UEFI AArch64 de première étape, vecteurs EL1, exception contrôlée, allocation/libération ASID et tick Generic Timer/GICv3. Ce ne sont pas des boots du noyau complet.
- **À intégrer :** entrée UEFI AArch64 complète, handoff mémoire, backend de tables de pages, scheduler, framework production d’IRQ/pilotes et boot/traps RISC-V.

### 3.2 Gestion mémoire

Le sous-système possède allocation de frames, structures de tables, réservations de plages virtuelles, arenas heap noyau et propriété des address spaces utilisateur. Toute mutation de table doit expliciter propriété, droits, invalidation TLB et rollback.

Fondations x86_64 : allocateur bitmap, heap précoce et croissance bornée sur frames; les arenas vides trop petites sont récupérées et leurs plages réutilisées. Ring 3 vérifie l’accès heap après changement de CR3 et peut remplir les 64 slots puis valider une grande allocation. Les échecs de mapping 4-level restaurent les permissions parentes; les slots hérités/réservés sont rejetés au chargement ELF.

Le backend AArch64 séparé possède un arbre TTBR0 4 KiB, attributs W^X, map/translate/unmap, récupération des tables, ASID et invalidation TLB. Il n’est pas encore initialisé depuis le handoff firmware. Restent : cycles de vie multi-processus complets, TLB shootdown SMP, suivi address-space par CPU et isolation DMA IOMMU.

### 3.3 Tâches et scheduling

Les objets tâche/thread posséderont contexte sauvegardé, pile noyau, référence address-space, état et métadonnées scheduler. La politique reste neutre à l’architecture; sauver/restaurer le contexte revient au HAL.

État expérimental : politique round-robin 64 tâches sans allocation, préemption PIT x86_64 mono-cœur, sauvegarde FXSAVE/FXRSTOR, stacks 16 KiB sur frames avec page de garde, reaping/réutilisation de tâches noyau, et smoke ELF Ring 3 mono-tâche. QEMU vérifie préemption, états MXCSR distincts, sortie/reaping et `write` Ring 3. Scheduling processus, SMP, affinité, XSAVE/AVX et primitives wait/block production restent absents.

### 3.4 IPC et capacités

Le cœur IPC devra vérifier propriété des endpoints, taille de messages et handles transférés. Une capacité sera une référence non forgeable vérifiée par le noyau avec droits explicites; les pointeurs utilisateur bruts ne donnent aucune autorité. La mémoire partagée exige vérification d’accès, durée de vie et teardown définis. Ce sous-système n’est pas implémenté; le smoke syscall actuel n’est pas IPC général.

### 3.5 VFS, stockage et réseau

Le namespace VFS et la durée de vie des objets doivent rester neutres à l’architecture. Les FS et pilotes utilisent des interfaces étroites. Sortir le stockage/réseau en user mode attend une isolation DMA réelle et IPC redémarrable.

État x86_64 précoce : découverte PCI bornée, registre fixe VirtIO legacy, pilotes RNG/block/net par polling avec queues DMA validées. Jusqu’à quatre instances par pilote. Block lit huit secteurs par requête; FAT16 minimal lecture seule; net possède RX/TX bornés et interface IPv4 sans allocation, ARP/UDP par carte. QEMU teste deux RNG, disques et NIC sur deux sous-réseaux et ARP/TFTP. DHCP, sockets, GPT, partitions étendues/logiques, IOMMU, sous-répertoires, noms longs, VFS et stockage inscriptible restent à implémenter.

## 4. Concurrence et SMP

Avant d’activer plusieurs CPU :
1. Ajouter stockage par CPU et identification CPU dans le contrat architecture.
2. Définir règles de locks sûres en IRQ, ordre des locks et restrictions NMI/FIQ.
3. Ajouter queues scheduler par CPU et affinité.
4. Implémenter acknowledgements TLB shootdown distant et destruction sûre des address spaces.
5. Mesurer contention et latence IRQ sous charges reproductibles.

Masquer les interruptions locales ne remplace pas un lock SMP. Atomiques et locks assurent l’exclusion entre CPU; désactiver les IRQ évite seulement la réentrée sur le même CPU.

## 5. DMA et isolation des périphériques

Placer un pilote en espace utilisateur ne l’isole pas à lui seul. Avant les pilotes périphériques non fiables, FLX doit fournir propriété des buffers DMA et pin/unpin, création/destruction de domaines IOMMU si disponible, interface commande bornée, IRQ médiées par noyau et récupération après crash/redémarrage. Jusque-là, les pilotes à DMA libre restent des composants noyau de confiance.

## 6. Politique de performance

Établir des baselines reproductibles avant optimisation : débit/latence alloc/free frames, coût d’activation address-space et TLB, locks et contention, latence IRQ→handler, dispatch scheduler incluant lookup contexte et copie FPU.

Noter modèle CPU, version/config QEMU, mémoire, compilateur, nombre d’itérations et percentiles. Le sample scheduler release QEMU de 32 changements a une forte variance de scheduling hôte; c’est une base, pas une preuve d’accélération. Chaque optimisation doit ajouter vérifications de correction et mesures avant/après. Un benchmark hôte n’est pas une mesure matériel/noyau.

## 7. État support architecture

| Cible | Compilation | Boot réel | État runtime |
|---|---|---|---|
| x86_64 UEFI | CI | QEMU/OVMF CI | ELF Ring 3 + smoke syscall `write` |
| AArch64 | Vérification CPU/MMU + build smoke UEFI | Image UEFI première étape QEMU `virt`; noyau complet non démarré | Exception contrôlée EL1, ASID et tick Generic Timer/GICv3; support complet expérimental |
| RISC-V 64 | Pas encore | Pas encore | Planifié |
| LoongArch64 | Pas encore | Pas encore | Recherche |

## 8. Critères de livraison

Un sous-système est terminé seulement si son contrat et propriété/durée de vie sont documentés, les opérations non supportées échouent explicitement, les cas succès/échec sont testés, le code cible est isolé derrière le HAL, les cibles bootables ont un smoke QEMU et les revendications performance ont des mesures reproductibles.

La cross-compilation ne valide pas le boot. Un prototype n’est pas un gestionnaire de processus production. Un jalon futur n’est pas une fonction implémentée.
