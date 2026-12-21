# VERİ KAYNAKLARI (Faz 1 + canlı denemeler, 19 Aralık 2026)

Kaynak raporlar: `research/opus-claude/CLAUDE_VERI.md`, `research/codex/CODEX_VERI.md`, `research/agy/AGY_VERI.md`; canlı denemeler `research/spikes/`. Hepsi belgelenmemiş iç formattır: sürüm güncellenince değişebilir. **Kural: veri yoksa halka/çubuk gri ve sessiz, hata/kırmızı değil.**

## Claude Code
| Ne | Kaynak | Durum |
|---|---|---|
| Kalan bağlam % | statusLine JSON: `context_window.remaining_percentage` (+ `used_percentage`, `context_window_size` = 1.000.000, `current_usage.*`) | **CANLI DOĞRULANDI** (v2.1.318, etkileşimli oturum) |
| Kota 5 saatlik / haftalık | statusLine JSON: `rate_limits.five_hour.{used_percentage,resets_at}` ve `rate_limits.seven_day.{...}` (resets_at = epoch saniye) | **CANLI DOĞRULANDI** (abone hesabı) |
| Diğer | `cost.total_cost_usd`, `model.{id,display_name}`, `session_id`, `transcript_path`, `cwd`, `effort.level`, `session_name`, `prompt_cache.*`, `exceeds_200k_tokens` | canlı |
| Oturum durumu | `~/.claude/sessions/<pid>.json` → `status` busy/idle/waiting (+`waitingFor`) | rapordan (güçlü), canlı DOĞRULANMADI |
| Alt ajanlar (iş devri) | `~/.claude/projects/<proje>/<oturum>/subagents/agent-<id>.jsonl` + `.meta.json` (`finished` yoksa çalışıyor) | rapordan (5/5), canlı DOĞRULANMADI |
| Başka CLI'a devir (codex/agy) | PreToolUse hook + süreç ağacı tarama | rapordan (4/5) |

**Yöntem (canlı kanıtlandı):** Miny, Claude'u `--settings <dosya-veya-json>` ile başlatır; ayarda `statusLine: {type:"command", command:"<miny-yardımcı>"}` bulunur. Ayar SADECE o oturum içindir, kullanıcının `settings.json`'u değişmez. Yardımcı stdin'deki JSON'u okuyup Miny'ye iletir (dosya/named pipe) ve statusLine için kısa bir metin basar. statusLine yalnızca **etkileşimli** oturumda çalışır (`-p` modunda tetiklenmez).
**Tuzaklar:** `--no-session-persistence` yalnız `--print` ile kullanılabilir. Claude başka bir Claude oturumunun içinden başlatılırsa `CLAUDE_CODE_CHILD_SESSION` gibi devralınan işaretler yüzünden transkript kaydı kapanıyor ve izin modu değişebiliyor; Miny, Claude'u başlatırken `CLAUDE_CODE_*` ve `ORCA_*` ortam değişkenlerini temizlemeli. Yardımcı çok hızlı olmalı (tek küçük Rust ikilisi; yavaş olursa arayüzü geciktirir).

## agy (Google Antigravity CLI, sürüm 1.6.0 görüldü; rapor 1.5.32 ile yazıldı)
| Ne | Kaynak | Durum |
|---|---|---|
| Kota | `agy usage --json` (env `AGY_CLI_DISABLE_AUTO_UPDATE=true`): `command.data.groups[].buckets[]` → `window` (`5h`/`weekly`), `remaining_fraction`, `reset_time` (ISO-8601). 6 sn sürdü | **CANLI DOĞRULANDI** |
| **İki model grubu, ayrı kota** | "Gemini Models" (Gemini 4 Neon/Carbon/Hydrogen, Orchestrator) ve "Claude and GPT models" | **CANLI DOĞRULANDI** |
| Bağlam | `conversations/<uuid>.db` → `gen_metadata` protobuf (`estimated_tokens_used`, `max_context_tokens`; Gemini 4 Neon 512.000); `brain/<uuid>/.system_generated/logs/transcript.jsonl` (`input_tokens`, `model`) | raporda kanıtlandı |
| Oturum listesi ve durum | `~/.gemini/antigravity-cli/conversation_summaries.db` (`status` = `CASCADE_RUN_STATUS_RUNNING`, `not_fully_idle`); hook'lar (`hooks.json`) | raporda doğrulandı |
| İş devri | `parent_conversation_id`, `nesting_depth`, `conversation_parents` | şema var; canlı örnek yok |
| Kota planı | Pro/Ultra: 5 saatlik + haftalık; Free/Plus: yalnız haftalık; Workspace/PAYG: sayaç yok (bilgi metni) | yerel belgeden |
**Not:** `agy conversations list` ~31 sn sürer, yoklamada KULLANMA; SQLite'ı `mode=ro` oku. İki `agy.exe` var (kullanıcının kurulumu `%LOCALAPPDATA%\agy\bin` ve Orca'nın kendi kopyası): Miny kullanıcının kurulumunu çalıştırmalı, Orca'dan bağımsız olmalı. 1.1.11 öncesi sürümlerde `/usage` kota harcayabilir.

## Codex CLI
| Ne | Kaynak | Durum |
|---|---|---|
| Oturum listesi | `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` (+ `archived_sessions`) | rapordan (dosya varlığı 5/5) |
| Bağlam | `token_count` olayı: `info.model_context_window`, `info.last_token_usage.input_tokens` → kalan % = 100·(1 − input/pencere) | rapordan (4/5) |
| Kota | `rate_limits.primary.{used_percent,resets_at,window_minutes}`: örneklerde **43200 dk = 30 günlük** tek pencere, `secondary` boş; anlık görüntü, eskiyebilir | rapordan (3/5) |
| Durum | zayıf (2/5): "onay bekliyor" sinyali yok → "boşta/bilinmiyor" | rapordan |
| İş devri | algılanamıyor (1/5) | rapordan |

## Tasarıma etkileri
1. Kota şeridi: **Claude** 5 saatlik + haftalık (canlı); **Codex** tek "30 günlük" çubuk + "son güncelleme" zamanı; **agy** iki grup (Gemini / Claude ve GPT) × (5 saatlik + haftalık), Free/Plus'ta yalnız haftalık, Workspace'te bilgi metni. Tuvale "veri yok" ve "agy iki grup" durumları eklenecek.
2. Halka (kalan bağlam): üç araç için de hesaplanabilir; Codex'te eskime işareti.
3. "Onay bekliyor": Claude ve agy'de var; Codex'te yok.
4. İş devri göstergesi: önce Claude (alt ajan) ve agy (parent kimliği); Codex yok.
5. Kullanıcının mevcut durumu (deney anı): Claude 5 saatlik %86 kullanılmış, haftalık %58; agy Gemini haftalık %89 kalan, 5 saatlik %87 kalan, Claude/GPT grubu haftalık %50 kalan.
