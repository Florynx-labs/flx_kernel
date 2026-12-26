# Avis relatifs aux composants tiers

Traduction de commodité de [`docs/THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md). Les textes originaux des licences sont conservés; en cas d’écart, la version originale fait autorité.

## Implémentation AArch64 de vibeOS

- Projet : Dimitri Fourny, vibeOS — https://github.com/DimitriFourny/vibeOS
- Licence amont : MIT (voir le fichier `LICENSE` amont).
- Révision auditée : `95012b38d239eb24bb902412b7308bf8873d0edc`.
- Les sources importées/adaptées doivent conserver les avis amont de copyright et de licence requis.
- Les adaptations FLX sont identifiées dans les fichiers concernés.

### Sources importées/adaptées

| Chemin FLX | Chemin amont | État |
|---|---|---|
| `kernel/src/arch/aarch64/cpu_ext.rs` | `kernel/src/arch/aarch64/cpu.rs` | IRQ save/restore, TPIDR_EL1, sondes DIT/PAN, ligne de cache et barrières adaptés. |
| `kernel/src/arch/aarch64/mmu.rs` | `kernel/src/arch/aarch64/mmu.rs` | Contrôles de traduction et primitives ASID/TLB adaptés; arbre TTBR0 quatre niveaux FLX utilisant l’allocateur partagé; LPA2 52 bits refusé. |
| `kernel/src/arch/aarch64/context.rs` | `kernel/src/arch/aarch64/context.rs` | Changement de contexte AAPCS64 et trampoline initial adaptés. |
| `kernel/src/arch/aarch64/fpu.rs` | `kernel/src/arch/aarch64/fpu.rs` | Sauvegarde/restauration FP/SIMD adaptée avec contrôle de fonctionnalité et d’accès. |
| `kernel/src/arch/aarch64/psci.rs` | `kernel/src/arch/aarch64/psci.rs` | Version PSCI, CPU_ON, arrêt/redémarrage et sélection du conduit DTB adaptés. |
| `kernel/src/arch/aarch64/gicv2.rs` | `kernel/src/arch/aarch64/gic/v2.rs` | Opérations GICv2 distributeur/interface CPU à bases mappées adaptées. |

### Travaux propres à FLX

- `kernel/src/arch/x86_64/cpu.rs` : énumération CPUID/XCR0 propre à FLX, non copiée de vibeOS.

## Règles de portage

1. Préserver les avis MIT amont lors d’une copie ou adaptation substantielle.
2. Enregistrer commit et chemin source exacts de chaque fichier importé.
3. Ne pas importer du code de bureau, d’espace utilisateur, de chargeur ou sans rapport dans le noyau.
4. Auditer instructions privilégiées, MMIO, interruptions, ordre mémoire et contrats unsafe selon le protocole de démarrage et HAL FLX.
5. La cryptographie amont n’est pas approuvée pour la production sans audit indépendant.

## Texte intégral de la licence MIT amont (vibeOS)

MIT License

Copyright (c) 2026 Dimitri Fourny

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
