<p align="center">
  <img src="assets/logo/miny-logo.svg" alt="Miny" height="72">
</p>

<p align="center">
  <b>Claude Code, Codex ve agy'yi yan yana çalıştırmak için hafif bir masaüstü çalışma alanı.</b><br>
  Sıfırdan Rust ile yazıldı. Electron tabanlı alternatiflere göre belleğin ve işlemcinin çok küçük bir kısmını kullanır.
</p>

<p align="center">
  <a href="README.md">English README → README.md</a>
</p>

---

## Neden Miny

Terminal yapay zeka ajanları harika, ama üç dört tanesini bir Electron çalışma alanında yürütmek, ajanlar daha başlamadan bir gigabayttan fazla RAM'e mal oluyor. Miny tek bir öncelik etrafında yazıldı: **mümkün olan en az bellek, işlemci ve ekran kartı kullanımı.**

| | Miny | Electron tabanlı ajan çalışma alanı |
|---|---|---|
| Uygulamanın boştaki belleği | **~85–110 MiB** | ~1,2 GB (aynı makinede ölçüldü) |
| Boşta işlemci | **~%0** (olay güdümlü, sürekli döngü yok) | sürekli |
| Çizim | CPU yazılım çizici, değişen bölgeye göre (ileride isteğe bağlı GPU) | Chromium + GPU süreci |

Rakamlar tek bir Windows 11 makinesinden (yöntem için [`docs/OLCUMLER.md`](docs/OLCUMLER.md)). Miny içinde çalıştırdığın ajan araçlarının (örneğin `claude`, yaklaşık 450 MB) belleği ayrıca sayılır: Miny onları küçültmez, sadece üstüne bir gigabayt daha eklemez.

## Özellikler

- **Tek pencerede birden çok gerçek terminal oturumu** (ConPTY + `alacritty_terminal`): Claude Code, Codex CLI, agy ve düz kabuk. Sekmeler, projeye göre gruplu oturum listesi, arama (`Ctrl+K`), yeni oturum için `Ctrl+T`.
- **Sekmeyi kapatmak oturumu öldürmez.** Oturumlar çalışmaya devam eder, listeden yeniden açılır. Uygulamayı kapatırken önce sorar, sonra her oturumun süreç ağacını temiz kapatır (Windows Job Object, yetim süreç yok).
- **Oturum başına RAM** listede görünür; bir oturum çok büyüyünce sakin sarı bir uyarı çıkar ve tek tıkla "yeniden başlat ve devam et" (`--continue`) sunar. Asla otomatik değil.
- **Oturum başına MCP.** Varsayılan: hiç MCP yok. Bir oturum için sunucuları seç, kaydet, yalnız o oturum `--mcp-config --strict-mcp-config` ile yeniden başlar. Miny seçilen sunucuların gerçekten çalıştığını da kontrol eder.
- **Kota şeridi:** Claude (5 saatlik ve haftalık), Codex ve agy için, her aracın kendi yerel verisinden okunur (hiçbir kimlik bilgisi okunmaz), *kullanılan* ya da *kalan* olarak gösterilir.
- **Klasör seçici** (yerel pencere ya da sürükle-bırak), **görüntü yapıştırma** (`Ctrl+V` pano görüntüsünü kaydedip yolunu ajana verir), yeniden başlatınca **oturum geri yükleme**.
- **Temalar:** Nane, Mavi, Pembe, Kırmızı, Siyah (OLED), Beyaz; yalnızca hareket varken çizen, yay tabanlı ve ucuz animasyonlar.
- **Ministür görünümü (deneysel):** aktif oturumun sohbet tarzı görünümü; Claude, Codex ve agy için, ajanın yaptığı işe tepki veren isteğe bağlı maskotlar.
- **Entegre hissettiren Ministür:** `/resume` ve `/model` gibi etkileşimli ajan ekranları gerçek terminal olarak açılır ve tüm tuşlar iletilir; canlı durum (çalışma fiili, geçen süre, token), Markdown tabloları, kalın yazı, alıntılar ve görev listeleri, düşünce satırları, yapılacaklar listesi ve tur başına token alt satırı.
- **Sessiz bitiş sesi:** bir ajan işini bitirdiğinde kısa bir sistem bildirim sesi (Ayarlar, varsayılan açık).
- **Ayarlardan kurulum ve giriş:** Claude Code, Codex ve agy için tek düğme: winget / npm ile kurar ya da girişi başlatır.
- Yazı tipleri: Figtree (arayüz) ve JetBrains Mono (terminal).

## Durum

Erken ve deneysel (`0.1.x`). Yalnızca Windows 10 (1809+) ve Windows 11: ConPTY ve Win32 API'lerini doğrudan kullanır. Kodlama ajanlarıyla yoğun şekilde geliştirildi ve turlar hâlinde denetlendi; pürüzler olabilir. Sorunlar ve katkılar memnuniyetle karşılanır.

## Derleme

Gereksinimler: Windows, güncel bir kararlı Rust araç zinciri (edition 2024) ve MSVC derleme araçları.

```powershell
cargo build --release
```

Uygulama `target\release\ade-app.exe`. Aynı klasörde derlenen `miny-status.exe` ve `miny-room.exe` dosyalarını yanında tut: Claude Code'un durum satırı kotayı `miny-status.exe` ile bildirir, ortak odadaki ajanlar da Miny'ye `miny-room.exe` üzerinden bağlanır.

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Mimari notları [`docs/`](docs/) altında (mimari, display-list API, ölçümler, veri kaynakları).

## Gizlilik

Miny tamamen senin makinende çalışır. Ajan kimlik bilgilerini ya da token'larını okumaz ve senin hakkında hiçbir şey göndermez. Tek ağ istekleri: agy CLI'ın kendi yaptığı `agy usage` çağrısı (açılışta ya da istek üzerine) ve yeni Miny sürümü var mı diye GitHub Releases API'ye yapılan tek istek (en fazla 12 saatte bir; kapatmak için `MINY_NO_UPDATE_CHECK=1`). Güncellemeler yalnızca bu deponun sürümlerinden indirilir ve kurulmadan önce sürüm notundaki SHA-256 ile doğrulanır. Miny yalnızca izin verilen alanları (ajan türü, klasör, başlık, o konuşmayı tam olarak yeniden açmak için kullanılan konuşma kimliği, pencere ve ayar durumu, son bilinen kota sayıları) saklar. Sohbet metni Miny tarafından diske asla yazılmaz.

## Lisans ve notlar

MIT, bkz. [`LICENSE`](LICENSE). Paketlenen yazı tipleri (Figtree, JetBrains Mono) SIL Open Font License altındadır; bkz. [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

"Claude", "Claude Code", "Codex", "OpenAI", "Antigravity", "agy" ve "Gemini" ilgili sahiplerinin ticari markalarıdır. Miny bağımsız bir projedir, bu şirketlerle bağlantısı yoktur ve onlarca onaylanmamıştır. Marka ikonları ve maskotlar (küçük, özgün saygı çizimleri) yalnızca Miny'nin barındırdığı araçları tanıtmak için kullanılır.
