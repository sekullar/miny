# Miny simgeleri

Tüm dosyalar `design\checkpoint3\*.dc.html` içindeki inline SVG'lerden betikle (`re` ile `d="..."` çekilerek) birebir çıkarıldı; yol verisi değiştirilmedi. Marka yollarının (Claude, Codex, agy) altı tuval dosyasının hepsinde aynı olduğu betikle doğrulandı (her dosyada 3 farklı uzun yol, hepsi bu üçünden biri).

## Marka işaretleri (renk dosyanın içinde sabit)

| Dosya | viewBox | Dolgu | Tuvalde kullanılan boy | Kaynak (Sistem.dc.html'deki not) | Lisans / not |
|---|---|---|---|---|---|
| `claude.svg` | 0 0 24 24 | `#D97757` | satır 14, alt satır –, sekme 14, kota 13, Sistem 22, büyük halka 44 | Simple Icons "claude" (kaynak claude.ai). Tuval: "Emin." | Simple Icons verisi CC0; **işaret Anthropic'e aittir** (marka hakkı lisanstan bağımsız). |
| `codex.svg` | 0 0 24 24 | `#C9D0D3` | satır 14, alt satır 12, sekme 14, kota 13, Sistem 22 | Simple Icons "openai". OpenAI işareti tek renk; koyu zeminde kısık açık gri verildi. Codex'e özel marka rengi doğrulanamadı. | Simple Icons CC0; **işaret OpenAI'ye aittir**. |
| `agy.svg` | 12 16 88 82 | `url(#agyGrad)` — doğrusal gradyan (0,0)→(1,1): 0 `#00B95C`, 0.35 `#FBBC04`, 0.62 `#FC413D`, 1 `#3186FF` | satır 15, alt satır 13, kota 14, Sistem 24 | antigravity.google/favicon.svg şekli. Resmi dolgu bulanık çok renkli katmanlar; tuvalde aynı dört renkle tek gradyana sadeleştirildi. Tuval: "Şekil emin, renk dağılımı yaklaşık." | **İşaret Google'a aittir.** Lisans DOĞRULANMADI (ağ çağrısı yapılmadı). |

Tuvaldeki ortak not (Sistem.dc.html): "Claude, OpenAI ve Google Antigravity işaretleri sahiplerine aittir; Miny'de yalnızca oturumda hangi aracın çalıştığını göstermek için kullanılır."

Not: Tuvalde agy gradyanı her dosyada tek bir gizli `<defs>` içinde (`id="agyGrad"`) tanımlıydı; `agy.svg` bunu kendi içine alır. agy viewBox'ı kare değil (88×82); dosyada `width=24 height=22.36` oranı korunur. Rust tarafında (resvg/tiny-skia gibi) `objectBoundingBox` gradyan desteği gerekir — DOĞRULANMADI.

Lisans iddiaları (Simple Icons = CC0) bu çalışmada ağdan kontrol edilmedi; bilinen genel bilgi olarak yazıldı: **DOĞRULANMADI**.

## Miny logosu

| Dosya | viewBox | Renk | Kaynak |
|---|---|---|---|
| `miny-logo.svg` | 0 0 22 22 | iz `#263036`, yay+nokta `#79BDB1` | Eski checkpoint3 kenar çubuğu simgesi (arşiv olarak korunuyor; Faz 6.2'den itibaren uygulamada kullanılmıyor). |

**Faz 6.3 Güncellemesi:** Nihai marka logosu olarak Aday 1 ("İkiz Kemer" — Figtree karakterinde yumuşak çift kemerli küçük harf `m`; sol gövde `#CFD6D8`, sağ kanat `#79BDB1`) seçildi. Tüm nihai varlıklar `assets/logo/` altında bu işaretten üretildi: `miny-mark.svg` (yalnız işaret), `miny-logo.svg` (renkli yatay kilit, Figtree 600 kelime işareti `<path>` yola çevrilmiş), `miny-logo-mono.svg` (tek renk `currentColor`, yola çevrilmiş), `miny-256.png`, `miny-512.png`, `miny.ico` (16, 24, 32, 48, 64, 128, 256 px gömülü PNG-in-ICO; 16 px ve 24 px optik kalınlık/boşluk düzeltmeli) ve `preview.png` (koyu/açık zemin doğrulaması). Sol üst kenar çubuğu, karşılama ekranı ve `winit` pencere/görev çubuğu ikonu `ade_ui::logo` üzerinden doğrudan `assets/logo/miny-mark.svg` tek kaynağını kullanır; Windows `.exe` dosya ikonu `crates/ade-app/build.rs` ile `miny.ico` kaynağından gömülür. Üç aday (`assets/logo/candidates/`) karşılaştırmalı arşiv olarak saklanmıştır.

## Arayüz simgeleri (hepsi `stroke="currentColor"`, `fill="none"`)

Renk çağıran bileşenden gelir. Tuvalde sabit renkle (`stroke="#8F9A9F"` vb.) yazılmış olanlar burada `currentColor`'a çevrildi; varsayılan rengi tabloda.

| Dosya | viewBox | Çizgi kalınlığı / uç | Tuvalde boy | Varsayılan renk | Nerede |
|---|---|---|---|---|---|
| `plus.svg` | 16 | 1.8 round (yeni sekmede 1.7) | 16 (Yeni oturum), 15 (Yeni sekme) | `#92C7BD` / `#8F9A9F` | Yeni oturum düğmesi, "+" yeni sekme |
| `search.svg` | 16 | 1.6 round (Ministür "Aradı" satırında 1.5) | 15 | `#8F9A9F` | Arama kutusu, Ministür "Aradı" |
| `folder.svg` | 16 | 1.5 join round | 13 | `#7C878C` | Proje grubu başlığı |
| `ram.svg` | 16 | 1.5 join round | 16 | `#8F9A9F` | "ADE toplam" |
| `settings.svg` | 16 | 1.5 round | 15 | `#BEC7CA` | Ayarlar düğmesi |
| `branch.svg` | 16 | 1.6 round (Ministür blokta 1.5) | 11 (rozet, sekme), 15 (Ministür blok) | `#8F9A9F` / `#7C878C` | Dal rozeti, sekme devir işareti, "Codex'e iş verdi" |
| `info.svg` | 16 | 1.5 round | 14 | `#7C878C` | "Kapatmak oturumu durdurmaz" |
| `alert.svg` | 16 | 1.6 round | 15 | `#D49393` | Devir: "agy hata verdi" bloğu |
| `tab-close.svg` | 10 | 1.6 round | 10 | `#7C878C` | Sekme kapat |
| `badge-x.svg` | 10 | 2 round (alt satırda 2.2) | 8 (ana satır), 7 (alt satır) | `#2B1E20` | Hata rozeti içi |
| `win-minimize.svg` | 12 | 1.3 | 12 | `#8F9A9F` | Pencere küçült |
| `win-maximize.svg` | 12 | 1.3 | 12 | `#8F9A9F` | Ekranı kapla |
| `win-close.svg` | 12 | 1.3 round | 12 | `#8F9A9F` | Pencereyi kapat |
| `file-read.svg` | 16 | 1.5 join round | 15 | `#8F9A9F` | Ministür "Dosya okudu" |
| `edit.svg` | 16 | 1.5 round | 15 | `#8F9A9F` | Ministür "Düzenledi" |
| `result-return.svg` | 16 | 1.6 round | 15 | `#79BDB1` | "Codex'ten sonuç geldi" |
| `chevron-right.svg` | 16 | 1.6 round | 12 | `#79BDB1` | "Oturuma git" |

Tuvalde olmayan (çizilmemiş) simgeler: "Komut çalıştırdı" (Ministür), "Düşünüyor…" (nokta ile yapılıyor, simge yok), RAM uyarı bandı ikonu (PLAN.md'de "farklı ikon" deniyor, tuvalde yok). Bunlar çıkarılmadı.

Lisans: arayüz simgeleri ve logo bu proje için tuvalde çizilmiş basit geometrilerdir (Miny'ye ait).
