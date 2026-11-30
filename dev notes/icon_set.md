# Icon Sets

Curated record of icon sets to consider for EcclesiaPDF UI, toolbars, animations, colored icons, and emojis.

Sizes below reflect each full official `@iconify-json/<prefix>` package unpacked on disk (measured 2026-11-28; gzipped over-the-wire download is roughly 25–30% of the unpacked size).

## UI & Toolbar Icon Sets

| # | Icon Set | Prefix | Link | Total Icons | Full Unpacked Size | License | Notes |
| --- | --- | --- | --- | ---: | ---: | --- | --- |
| 1 | Iconoven | `iconoven` | https://icon-sets.iconify.design/iconoven/ | 18,236 | 6.43 MB | MIT | Added 2026-11-27; nice |
| 2 | IconPark TwoTone | `icon-park-twotone` | https://icon-sets.iconify.design/icon-park-twotone/ | 1,944 | 1.00 MB | Apache-2.0 | Added 2026-11-27 |
| 3 | Bootstrap Icons | `bi` | https://icon-sets.iconify.design/bi/ | 2,078 | 1.05 MB | MIT | Added 2026-11-27 |
| 4 | Coolicons | `coolicons` | https://icon-sets.iconify.design/coolicons/ | 28,770 | 10.87 MB | MIT | Added 2026-11-28; very nice with many variants |
| 5 | Heroicons | `heroicons` | https://icon-sets.iconify.design/heroicons/ | 1,288 | 0.60 MB (615 KB) | MIT | Added 2026-11-28; nice |
| 6 | BoxIcons | `boxicons` | https://icon-sets.iconify.design/boxicons/ | 3,768 | 1.40 MB | MIT | Added 2026-11-28; nice |
| 7 | Tabler Icons | `tabler` | https://icon-sets.iconify.design/tabler/ | 6,563 | 2.15 MB | MIT | Added 2026-11-28; nice |
| 8 | Lucide Extended | `lucide-extended` | https://icon-sets.iconify.design/lucide-extended/ | 3,005 | 1.61 MB | ISC | Added 2026-11-28; nice |
| 9 | Myna UI Icons | `mynaui` | https://icon-sets.iconify.design/mynaui/ | 2,622 | 1.45 MB | MIT | Added 2026-11-28; nice |
| 10 | Material Line Icons | `line-md` | https://icon-sets.iconify.design/line-md/ | 1,218 | 2.11 MB | MIT | Added 2026-11-28; nice (also supports animations) |
| 11 | Material Symbols | `material-symbols` | https://icon-sets.iconify.design/material-symbols/ | 15,806 | 8.53 MB | Apache-2.0 | Added 2026-11-28; nice |
| 12 | Material Design Icons | `mdi` | https://icon-sets.iconify.design/mdi/ | 7,447 | 3.31 MB | Apache-2.0 | Added 2026-11-28; nice |
| 13 | Fluent UI System Icons | `fluent` | https://icon-sets.iconify.design/fluent/ | 20,015 | 12.12 MB | MIT | Added 2026-11-28 |
| 14 | Solar | `solar` | https://icon-sets.iconify.design/solar/ | 9,576 | 12.61 MB | CC-BY-4.0 | Added 2026-11-28 (attribution required if bundled) |
| 15 | Cuida Icons | `cuida` | https://icon-sets.iconify.design/cuida/ | 182 | 0.14 MB (147 KB) | Apache-2.0 | Added 2026-11-28 |
| 16 | Mage Icons | `mage` | https://icon-sets.iconify.design/mage/ | 1,042 | 0.55 MB (567 KB) | Apache-2.0 | Added 2026-11-28 |

## Animation / Loading Icon Sets

| # | Icon Set | Prefix | Link | Total Icons | Full Unpacked Size | License | Notes |
| --- | --- | --- | --- | ---: | ---: | --- | --- |
| 1 | SVG Spinners | `svg-spinners` | https://icon-sets.iconify.design/svg-spinners/ | 46 | 0.06 MB (58 KB) | MIT | Added 2026-11-28; loading & spinner animations |
| 2 | Material Line Icons | `line-md` | https://icon-sets.iconify.design/line-md/ | 1,218 | 2.11 MB | MIT | Added 2026-11-28; animated line icons & loaders (counted once in total) |

## Colored Icon Sets

| # | Icon Set | Prefix | Link | Total Icons | Full Unpacked Size | License | Notes |
| --- | --- | --- | --- | ---: | ---: | --- | --- |
| 1 | with icons Dock | `withicons-dock` | https://icon-sets.iconify.design/withicons-dock/ | 1,000 | 6.16 MB | MIT | Added 2026-11-28 |

## Emoji Icon Sets

| # | Icon Set | Prefix | Link | Total Icons | Full Unpacked Size | License | Notes |
| --- | --- | --- | --- | ---: | ---: | --- | --- |
| 1 | Fluent Emoji High Contrast | `fluent-emoji-high-contrast` | https://icon-sets.iconify.design/fluent-emoji-high-contrast/ | 1,595 | 2.71 MB | MIT | Added 2026-11-28 |
| 2 | Fluent Emoji Flat | `fluent-emoji-flat` | https://icon-sets.iconify.design/fluent-emoji-flat/ | 3,145 | 8.74 MB | MIT | Added 2026-11-28 |
| 3 | Xero Emoji | `xero-emoji` | https://icon-sets.iconify.design/xero-emoji/ | 3,958 | 54.26 MB | CC-BY-4.0 | Added 2026-11-28 (attribution required if bundled) |

## Summary & Bundling Notes

- **UI & Animation subtotal (17 unique sets):** **123,606 icons**, **66.01 MB** unpacked on disk.
- **Colored Icons subtotal (1 set):** **1,000 icons**, **6.16 MB** unpacked on disk.
- **Emoji subtotal (3 sets):** **8,698 icons**, **65.71 MB** unpacked on disk.
- **Combined total (all 21 unique sets):** **133,304 icons**, **137.88 MB** unpacked on disk.
- **Shipping inside EcclesiaPDF:** Only the selected icons for the 4 chosen icon sets (~166 icons × 4 = 664 SVGs) plus selected loading spinners or emojis need to be embedded in the app (~250–400 KB for the 4 toolbar sets), rather than the full 138 MB catalog.
- **Licensing:** 19 of the 21 sets are `MIT`, `ISC`, or `Apache-2.0`; `solar` and `xero-emoji` are `CC-BY-4.0` (attribution required if bundled).
