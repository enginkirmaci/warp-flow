# Capability Map: UI language and state system

Status: **implemented** (2026-12-24; altı açık soru önerildiği gibi yanıtlandı)
Date: 2026-12-24
Umbrella: [`SPEC-ui-language.md`](SPEC-ui-language.md) · Audit:
`reports/ui-audit/` (`00-synthesis.md` bu ağaçta yok; `findings/` ve
`screens/` dizinleri boş)

Bu harita, denetimin 17 P0 bulgusunu **tek bir sözlük ve tek bir sayı kaynağı** üzerinde
toplayıp bağımsız test edilebilir modüllere böler. Onaylanmadan hiçbir modül spec'i yazılmaz.

| Module id | Responsibility | Depends on |
|---|---|---|
| `copy-and-vocabulary` | Tek sözlük: terim tablosu, çoğullaştırma, lane/durum sözcükleri, boş/hata/yükleme cümleleri, eylem etiketleri. Ekranlar literal string yazmaz. `src/ui/copy.rs` + `tests/copy_probe.rs`. Görünür sayfa üretmez. | — |
| `scope-counts` | Tek sayım: `ScopeCounts` + `need_you` tanımı; liste başlığı, title bar grubu, rail pip'i ve board cümlesi bu tek kaynaktan okur. Attention tanımı S2 kararına bağlı. | — |
| `engine-task-diff` | Engine tarafı: bir task'ın diff'i merge tabanına göre ve `.scratch/` defteri hariç hesaplanır. | — |
| `run-head-and-gates` | Run head ve karar kapıları: durum sözcüğü, ilk karede bir eylem, kapı kartının kanıt sunumu (tarttığı belgeyi adıyla gösterir), yıkıcı tarafın sonucu yazması. | `copy-and-vocabulary`, `scope-counts` |
| `run-steps-and-evidence` | Adım kaydı: adım başına değişen dosyalar, "Run artifacts" ile "Changed files" ayrımı, adım/session/attempt sunumu, gate çıktısı. | `copy-and-vocabulary`, `engine-task-diff` |
| `runs-board` | Liste ve board: iki listenin tek grameri, kapsam=filtre ayrımı, lane görünürlüğü ve tek grid kuralı, kart başlığı/sayacı, kalıcı sort. | `copy-and-vocabulary`, `scope-counts` |
| `repos-landing` | Repos iniş sayfası: `Needs you → Open in → Status → Flows`; satırdaki vaat sayısı ile sayfanın gösterdiği tutarlı. | `scope-counts`, `runs-board` |
| `shell-and-settings` | Title bar kelime taşıyabilir mi (S1), rail pip tutarlılığı, Back adları, composer'ın Generate açıklaması, Settings alanının görünürlüğü. | `copy-and-vocabulary`, `scope-counts` |

Build order (bağımlılık yönü, döngü yok):

```
copy-and-vocabulary ─┬─> scope-counts ─┬─> run-head-and-gates
                     │                 ├─> runs-board ─> repos-landing
                     │                 └─> shell-and-settings
                     ├─> run-steps-and-evidence
                     └─> (engine-task-diff: bağımsız, paralel)
engine-task-diff ────────┘ (yalnız run-steps-and-evidence onu tüketir)
```

`copy-and-vocabulary` her şeyin önünde: 22 P1 bulgusunun yarısı ve üç P0 yalnız sözlüğe bağlı.
`engine-task-diff` UI'ya bağımlı değil, ayrı bir crate'te, paralel yürüyebilir.

## Modül sınırları

- **`copy-and-vocabulary`** `src/ui/copy.rs` dosyasının tek sahibi; başka modül bu dosyaya
  yazmaz, yalnız okur. Var olan `ui/mod.rs` içindeki `plural`/`count_word` buraya taşınır
  (davranış değişmez, imza korunur).
- **`scope-counts`** `src/store/model.rs` içindeki `ScopeCounts` tanımına ve onu besleyen
  tek yardımcıya sahip; `runs.rs`, `board.rs`, `chrome.rs`, `status_group.rs` yalnız okur.
- **`engine-task-diff`** `crates/warp-flow-core/src/diff.rs` dosyasının tek sahibi; UI
  tarafında değişiklik yok.
- **`run-head-and-gates`** `src/ui/run.rs`, `run_question.rs`, `detail.rs` sahibi.
- **`run-steps-and-evidence`** `src/ui/run_record.rs`, `run_rail.rs` sahibi.
- **`runs-board`** `src/ui/runs.rs`, `board.rs`, `board_model.rs` sahibi.
- **`repos-landing`** `src/ui/repo_flows.rs`, `repos.rs` (detay tarafı) sahibi.
- **`shell-and-settings`** `src/ui/chrome.rs`, `status_group.rs`, `actions.rs`,
  `flow_compose.rs`, `screens/settings.rs` sahibi.

Ortak entegrasyon dosyaları (`src/ui/window.rs`, `src/ui/mod.rs`, `src/theme.rs`,
`Cargo.toml`/`Cargo.lock`): her dalga için tek entegrasyon sahibi. Özellik ajanları yeni
dosya ve kendi modül sınırlarındaki değişikliği yazar; ortak yönlendirici dosyalarda
yarışmaz.

## Paralel iş

- Gün bir: `copy-and-vocabulary` ve `engine-task-diff` ayrık ağaçlara dokunur, paralel.
- Sözlük indikten sonra: `scope-counts` tek başına iner (sayı tanımı kararı S2'ye bağlı).
- Sonra üç kol paralel: `run-head-and-gates`, `runs-board`, `run-steps-and-evidence`
  (sonuncusu `engine-task-diff`'i bekler ama UI tarafına sözlük yeter).
- `repos-landing` ve `shell-and-settings` en sonda; ikisi de `scope-counts`'a bağlı.

## Kapsam dışı (bu haritada modül yok)

Komut paleti, Settings arama motoru, motion/tipografi rampası, yeni board düzeni tasarımı,
engine retry/merge politikası — bunlar ayrı initiative'lar.

## Onay notu

Harita ve terminoloji tablosu 2026-12-24'te onaylandı; altı açık soru (S1–S6) önerildiği
gibi yanıtlandı. Bir terim satırı sonradan itiraz edilirse o kavram eski adıyla kalır ve bu
initiative'ın dışında sayılır.
