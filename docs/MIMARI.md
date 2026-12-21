# MİMARİ

## Katmanlar
```
┌─────────────────────────────────────────────────────┐
│ ÇEKİRDEK (çizimden bağımsız)                         │
│  termcore: PTY + alacritty_terminal (ekran tamponu)  │
│  oturumlar · ajan durumu · RAM ölçümü · MCP · ayarlar│
└───────────────┬─────────────────────────────────────┘
                │ çizilecek şey listesi (DisplayList)
         ┌──────┴────────┐
         ▼               ▼
    CPU ressamı     GPU ressamı (isteğe bağlı, sonra)
    softbuffer      OpenGL / wgpu
```
Pencere ve girdi: `winit`. Çekirdek ressamı bilmez; ressam çekirdeği bilmez, yalnız listeyi okur.

## Çizilecek şey listesi (DisplayList)
Ekranın, kimin çizeceğinden bağımsız tarifi. Örnek öğeler:
- `Rect { x, y, w, h, renk, köşe_yarıçapı }`
- `Text { x, y, metin, renk, boyut, font }` (terminal ızgarası için `Run { satır, sütun, hücreler[] }` biçimi)
- `Line { x1, y1, x2, y2, kalınlık, renk }`
- `Ring { cx, cy, yarıçap, kalınlık, oran, renk }` (oturum halkası: KALAN BAĞLAM oranı; RAM halkada değil, metinde/rozette)
- `Clip { x, y, w, h }` ve `Damage` bilgisi (yalnız değişen satırlar/alanlar)

Kurallar:
- Liste her karede sıfırdan üretilmez; yalnızca değişen kısımlar için `Damage` işaretlenir (boşta CPU ≈ %0).
- Liste çözünürlükten bağımsız mantıksal piksel kullanır; ressam DPI ölçeğini uygular.
- İki ressam aynı listeden aynı görünümü çizmeli: ortak "referans görüntü" testi (altın görüntü karşılaştırması) yazılacak.

## CPU ressamı (varsayılan)
- `winit` + `softbuffer` + `fontdue` (prototipte doğrulandı: `prototypes/bench-soft`).
- Arka tampon bellekte tutulur; yalnız hash'i değişen satırlar yeniden çizilir; `present_with_damage`.
- Kare sınırı ~60 fps (16 ms), olaylar birleştirilir.
- Bilinen eksikler: gri tonlamalı yumuşatma, yazı yedeği yok (emoji/kutu karakterleri), seçme/kopyalama yok, yüksek DPI ve çok büyük pencere ölçülmedi.

## GPU ressamı (sonra, isteğe bağlı)
- Aynı listeyi OpenGL (ya da wgpu GL arka ucu) ile çizer: yazı atlası + dikdörtgenler.
- **Tembel yüklenir:** kullanıcı açana kadar GPU yığını belleğe hiç gelmez (prototip: egui+GL 187 MB özel + 80 MB GPU; DX12/Vulkan çok daha ağır, kullanma). Kendi küçük çizicimizin maliyeti ölçülmedi.
- Düşük güç adaptörü tercih edilir (NVIDIA kartı uyandırılmaz).

## "GPU açalım mı" akışı
1. Her kare çizim süresi ölçülür (örn. son 5 sn'de ortalama çizim süresi kare bütçesinin %50'sinden fazla).
2. Eşik aşılırsa **sağ altta tek bildirim**: "ADE şu anda çok fazla görüntü işlemi yapıyor. GPU kullanımını açalım mı?" [Aç] [Açma] [Bir daha sorma]; metinde: "kısa bir titreme olabilir".
3. Aç → CPU yüzeyi bırakılır, GPU yüzeyi kurulur, son kare tutulur (titreme en aza indirilir). Açma → devam; aynı oturumda tekrar sorulmaz.
4. İlk sürüm güvenli alternatifi: seçim ayarda, yeniden başlatınca geçerli. Anında geçiş ayrı ve ölçülerek eklenir (aynı pencerede GDI→GL geçişinde takılma/titreme riski).
5. Ayarlarda: Çizim = CPU / GPU / Otomatik.

## Oturum modeli
- Her oturum = bir terminal paneli + (varsa) bir ajan (Claude/Codex). Durum: çalışıyor / onay bekliyor / bitti / boşta / hata.
- Oturum başına RAM = o oturumun süreç ağacı (ajan + MCP + kabuk), `PrivateMemorySize64`; RAM alt yazıda ve rozette gösterilir (halka = kalan bağlam, bkz. PLAN). MCP payı süreç ağacından ayrılabiliyorsa gösterilir, değilse "tahmini".
- Ajanı tanıma: Orca'da bir `agentStatus` olayı vardı; bizde kendi ConPTY alt sürecini ve komut satırını izleyerek (claude.exe ve bayrakları) ya da Claude hook/çıktısından.
- Bağlam yüzdesi: güvenilir kaynak yok (terminal modunda token alanı bulunamadı). Olası kaynak: `~/.claude/projects/*.jsonl` içindeki kullanım alanları (doğrulanmadı).

## Terminal ve ajan notları
- Claude Code bir TUI'dir; içindeki yerleşimi değiştiremeyiz. Etrafını (başlık, halka, uyarı, durum) ve renk eşlemesini (ANSI paleti), font ve satır aralığını biz belirleriz.
- Satır aralığı: xterm'de hücre yüksekliğini çarpar; 1,6 ekrana sığan satırı ~%16 azaltır, 1,25–1,35 doğru aralık.
- Kaydırma geçmişi sıkıştırılmış tutulacak (RAM hedefi).
