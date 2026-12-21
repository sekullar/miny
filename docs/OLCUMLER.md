# ÖLÇÜMLER

## Yöntem
- Süreç: `PrivateMemorySize64` (asıl), `WorkingSet64` (yan), CPU = 8 sn'lik `TotalProcessorTime` farkı (tek çekirdek yüzdesi), GPU = `\GPU Process Memory(pid_*)\Dedicated+Shared Usage` ve `\GPU Engine(pid_*)\Utilization Percentage`.
- Aynı pencere boyutu (960×600), içinde terminal (`cmd /k` boşta; `cmd /c stress.cmd` yük).
- Yük testi: 400.000 satır (`prototypes/stress.cmd`; bulunamazsa `for /l` ile `echo line %i The quick brown fox ...`). Aşırı bir test; gerçek kullanımda Claude birkaç satır basar.
- Not: her ölçüm sütunu yalnızca prototip sürecidir; terminalin çalıştırdığı kabuk/konsol (~58 MB) hariç.

## Prototipler, boşta
| Çizim | Özel bellek | Çalışan bellek | GPU belleği | CPU |
|---|---|---|---|---|
| **CPU (yazılım)** `bench-soft` | **24 MB** | 32 MB | **0** | %0 |
| egui + OpenGL | 187–243 MB | 132–194 MB | ~80 MB | %0–0,4 |
| egui + Vulkan | 314 MB | 347 MB | 281 MB | %0 |
| egui + DX12 (varsayılan) | 377–483 MB | 305–452 MB | 266–325 MB | %0 |

## Prototipler, aşırı yük (400k satır)
| Çizim | Özel bellek | CPU (1 çekirdek) | GPU motoru |
|---|---|---|---|
| CPU (yazılım), kare sınırsız | 33 MB | ~%116 | 0 |
| CPU (yazılım), 60 fps sınırı | 33 MB | ~%91–93 | 0 |
| egui + OpenGL | 203 MB | ~%65 | %18 |

Yorum: yoğun akışta CPU ressamı daha çok işlemci yiyor (çizim + terminal ayrıştırma); ayrıştırma maliyeti iki tarafta aynı. İyileştirme alanı: yalnız değişen hücreleri çizmek, hash/kopyalama maliyetini düşürmek.

## Orca (kıyas, `orca-dev` ağacı, 2 oturum, özel bellek)
- Toplam ~3,9 GB: Claude 717 + 829 MB, MCP süreçleri 455 + 574 MB, Orca ana/GPU/render/daemon/yardımcılar ~1,16 GB, kabuklar ~0,28 GB.
- Orca tek pencere boşta ~1,16 GB (GPU ivmesi kapalıysa −241 MB, daha önce ölçüldü).
- Yamalı Orca'da bile devam ettirilen oturumlar `--strict-mcp-config` almıyor (ölçüldü: 2 oturumda 3 MCP × 2 kopya).

## Doğrulanmamışlar
- Yük altında CPU ressamının iyileştirilmiş hali.
- Yüksek DPI ve 4K'da CPU çizim maliyeti.
- Düşük güç tercihinin gerçekten iGPU'yu seçtiği (GPU belleği düşük çıktı; adaptör adı doğrulanmadı).
- `--continue` yeniden başlatmasının oturum RAM'ini ne kadar düşürdüğü.
- Çalışırken CPU→GPU geçişinde titreme.
- Kendi küçük OpenGL çizicisinin bellek maliyeti.
