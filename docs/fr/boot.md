# FLX Kernel — système de démarrage

## x86_64

La console utilise le framebuffer linéaire transmis par le chargeur UEFI (généralement fourni par GOP). FLX dessine les pixels en logiciel et ne change pas le mode vidéo par cette console. L’adressage tient compte du stride, du nombre d’octets par pixel et de la taille du tampon. Les formats étroits non pris en charge sont ignorés sans écrire hors des limites. Cette console générique ne constitue pas un pilote graphique natif.

La découverte ACPI vérifie les bornes et sommes de contrôle du RSDP et de la table racine fournis par le chargeur, puis recense dans la MADT les processeurs xAPIC/x2APIC actifs, les I/O APIC et les redirections IRQ historiques. Cette étape est en lecture seule; le PIC reste disponible pendant le réglage des routes APIC.

La phase x2APIC vérifie la capacité CPUID, active les MSR APIC, installe un vecteur spurious et valide un self-IPI avec EOI. CI utilise QEMU `qemu64,+x2apic`; le CPU QEMU par défaut a été observé en fallback PIC. Le timer local est calibré avec les ticks PIT, testé en périodique puis arrêté; le PIT reste l’horloge active du scheduler. PIT, clavier et souris ont des routes IO-APIC distinctes en x2APIC. La sonde mappe chaque page des registres MADT dans une fenêtre virtuelle avec attributs cache-disable/write-through et lit l’identifiant, la version et le nombre d’entrées. L’IRQ PIT0 passe par GSI 2 sous QEMU; en cas d’expiration, la route est masquée et le PIC restauré. Les routes PS/2 sont activées après l’initialisation des périphériques et des handlers. QEMU a injecté une touche réémise sur série et plusieurs IRQ12 lors du mouvement de souris; le profil CPU par défaut conserve le fallback PIC.

Le boot release rapporte la durée entrée noyau→idle à partir du TSC si sa fréquence est disponible via CPUID, sinon l’estime sur le premier tick PIT. Il rapporte aussi les frames libres. Idle utilise `HLT`; l’échantillonnage CPU/RSS côté QEMU hôte ne fait pas partie de cette mesure invitée.

Le démarrage de production utilise actuellement `bootloader_api` sur x86_64. CI le lance sous QEMU/OVMF et vérifie mémoire, PCI, interruptions, paging et le smoke Ring 3. Le PCI suit les bus secondaires des ponts, stocke au plus 128 fonctions et décode les BAR en lecture. Le registre statique associe les identifiants VirtIO RNG, block et net. Chaque pilote peut attacher quatre instances avec état et arène DMA séparés; un échec d’attachement annule le lot. L’état IPv4/UDP est borné par interface. Chaque zone DMA contiguë sous 4 Gio est validée avant l’activation du Bus Master.

La souris PS/2 utilise IRQ12; attentes et retries ACK/RESEND sont bornés, les paquets désynchronisés ou en overflow sont rejetés et les événements entrent dans une file fixe avec compteur de pertes. VirtIO RNG/block/net valident les indices de ring; complétion invalide ou timeout réinitialise le périphérique avant de désactiver Bus Master. Block lit jusqu’à huit secteurs par requête; QEMU démarre deux disques en lecture seule. Le lecteur FAT16 monte une partition MBR primaire et lit un fichier racine 8.3 de 700 octets réparti sur deux clusters. Net utilise huit buffers RX et une file TX fixe; chaque interface IPv4 possède son cache ARP, sa file UDP et ses statistiques. Deux sous-réseaux QEMU valident ARP vers la passerelle et la réception d’un fichier TFTP déterministe; la première carte valide deux transmissions TX. DHCP, sockets, GPT, partitions étendues, IOMMU, configuration générale des BAR et MSI ne sont pas implémentés.

## Bring-up AArch64 première étape

L’image séparée `flx-aarch64-uefi-smoke` cible `aarch64-unknown-uefi` et le chemin amovible `EFI/BOOT/BOOTAA64.EFI`. Elle initialise PL011 de QEMU virt à `0x09000000`, installe les vecteurs EL1, déclenche une exception `BRK #0xF00` contrôlée et alloue/libère un ASID matériel via le code MMU de production.

Quand le firmware publie une entrée FDT, le smoke en extrait les plages GICv3 et les utilise pour initialiser le timer. Le firmware UEFI QEMU actuel ne publie pas cette entrée; le smoke sélectionne alors explicitement le profil GIC de QEMU virt. Le redistributor du CPU de boot est réveillé, le PPI du timer physique EL1 (INTID 30) est activé, l’interface ICC est configurée et les interruptions sont acquittées avec EOI. Generic Timer programme `CNTP_TVAL_EL0` depuis `CNTFRQ_EL0`; les IRQ restent masquées jusqu’à l’installation des vecteurs et du GIC. Le handler préserve/restaure x0–x30 et réarme le timer. FIQ et SError restent fail-stop. Le smoke passe les marqueurs boot, exception, ASID et timer sous QEMU.

Ce n’est **pas encore le port complet du noyau FLX** : le point d’entrée `bootloader_api` x86_64, la mémoire, timer/GIC et scheduler ne sont pas intégrés à cette image. Le backend de tables AArch64 existe mais n’est pas relié au boot de production.

## Smoke RISC-V QEMU `virt`

`flx-riscv64-qemu-smoke` est un ELF séparé lancé par OpenSBI en S-mode. Il installe une pile de boot, analyse le handoff hart/DTB réel et valide les plages mémoire décrites à la racine du DTB. Ces plages ne sont pas utilisées par l’allocateur tant que les réservations firmware/noyau ne sont pas retirées. Le smoke vérifie aussi, via le backend architecture, l’extension SBI Base pour TIME et programme un timer unique avant d’attendre avec les interruptions masquées. Exécuter `bash tools/ci/check_riscv64_qemu.sh 20`. Cela valide seulement le handoff QEMU/OpenSBI et l’appel SBI : pas d’entrée noyau complet, répartiteur de traps, livraison d’IRQ timer, PLIC, Sv39 ni scheduler.

## Niveaux de validation

- **Cross-compilation :** Rust produit l’image AArch64 UEFI PE/COFF.
- **Boot firmware :** QEMU UEFI charge `EFI/BOOT/BOOTAA64.EFI`.
- **Marqueurs runtime :** PL011 confirme l’entrée, l’exception, l’ASID et les ticks timer.
- **Boot du noyau complet :** reste à faire; mémoire, exceptions, interruptions et sous-systèmes noyau doivent être initialisés.
