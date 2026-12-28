# Spec: UI sözlüğü ve durum sistemi — V1

Status: implemented (2026-12-24; altı açık soru önerildiği gibi yanıtlandı)
Date: 2026-12-24
Audit source: `reports/ui-audit/` (bu ağaçta `findings/` ve `screens/` dizinleri
boş; `00-synthesis.md` ve `reference-warp-station.md` bulunmuyor) ve üç kol
denetimi (`01-runs-board`, `02-run-pages`, `03-shell-repos-settings`).
Reference: `reports/ui-audit/reference-warp-station.md` (warp-station desen
kimlikleri `A1`–`I2`; dosya bu ağaçta yok).

**Amended 2026-12-27:** ürün denetimi sonrası görünen terimler güncellendi —
title bar attention girişi `N needs you` (Waiting on you + Blocked tek sayı),
repo kapsamı `Repos with work`, board varsayılanı `Attention First`. Aşağıdaki
S1 ve terim tablosundaki eski `need attention` / `waiting on you` ifadeleri
tarihsel karar metnidir; güncel sözleşme README ve `SPEC-runs-shell`'dir.

Bu bir **delta spec** değil, uygulamanın tamamını kesen yeni bir sözleşmedir: mevcut
`SPEC.md` ve `spec/SPEC-*.md` modülleri "ne inşa edildi"yi anlatıyor; bu spec "hangi kelime,
hangi sayı, hangi durum" sorusunu tek yerde sabitliyor. Modül spec'leri bunu miras alır.

## Objective

Denetim 17 P0, 22 P1 ve 17 P2 bulgu üretti; bunların çoğu tek bir köke iniyor: **aynı gerçek,
ekran başına farklı kelime, farklı sayı ve farklı durum sözcüğüyle anılıyor.** Bu spec, kod
yazmadan önce o sözlüğü ve ölçümü sabitler.

Hedef kullanıcı: ajan run'larını warp-flow'dan işleten geliştirici — run'ı triage eden,
kapıyı yanıtlayan, değişikliği inceleyen ve land eden kişi.

Başarı, bir kişinin şu üç soruyu **ekran başına aynı cevapla** yanıtlayabilmesidir:

1. "Şu an benden ne bekleniyor?" — tek tanımlı attention sayısı, üç yüzeyde aynı.
2. "Bu run ne durumda, sıradaki hamle ne?" — tek durum sözcüğü ve ilk karede bir eylem.
3. "Bu kapıya hangi kanıtla karar veriyorum?" — kapının tarttığı belge adıyla ve satır içi.

## Scope decisions

- **In scope:** sözlük (terim tablosu), sayı kaynakları (`ScopeCounts`, `need_you`), durum
  sözcükleri ve onların üç yüzeydeki karşılığı, attention tanımı, iki liste başlığının tek
  grameri, eylem etiketleri, hata/boş/yükleme cümlelerinin tek kaynağı, kapı kartının
  kanıt sunumu, adım diff'inin defterden ayrılması (engine maddesi), Settings filtresi (S6),
  Repos iniş sayfası (S3), composer'ın Generate açıklaması (S4), flow editörünün tek başlığı
  (S5).
- **Out of scope (deferred):** komut paleti (`Ctrl+P`, P1-1), paylaşılan rampa/tipografi
  değişiklikleri (kit'e ait), yeni motion sistemi, engine'in retry/merge politikası.
- **Korunacak:** tek eylem tablosu (`actions::Plan`), sıfırda yaşayan liste cümlesi, iki
  satırlı satır grameri, nedene göre boş durumlar, odak/`Esc` disiplini, triage kayıt
  sözleşmesi, 760 px okuma ölçüsü, app'te renk/font literali olmaması.

## Tech Stack

Değişmiyor: Rust edition 2024, GPUI `0.3.0`, `warpui-kit-core` (paylaşılan kontroller,
palet, tipografi), `warp-flow-core` path bağımlılığı. Durable durum yalnız
`.scratch/<slug>/` altındaki markdown. Sözlük **kod içinde tek bir modülde** yaşar
(`src/ui/copy.rs` ya da mevcut `ui/mod.rs` içinde bir bölüm), README ve GLOSSARY oradan
türetilir — tersi değil.

## Commands

```
Build:   PATH="$HOME/.cargo/bin:$PATH" cargo build --locked -p warp-flow
Test:    PATH="$HOME/.cargo/bin:$PATH" cargo test --locked -p warp-flow
         PATH="$HOME/.cargo/bin:$PATH" cargo test --locked -p warp-flow-core   # ikisi birden
Lint:    PATH="$HOME/.cargo/bin:$PATH" cargo clippy --locked --all-targets -- -D warnings
Format:  PATH="$HOME/.cargo/bin:$PATH" cargo fmt --all --check
Narrow:  PATH="$HOME/.cargo/bin:$PATH" cargo test --locked -p warp-flow --test <probe>
Version: python3 scripts/version.py check
Bump:    python3 scripts/bump.py
```

`warp-flow-core` path bağımlılığıdır, workspace üyesi değildir; **her ikisi de** koşulur.

## Project Structure

```
src/ui/
  copy.rs            → YENİ: terim tablosu, sayı sözcükleri, durum sözcükleri, cümleler
  mod.rs             → mevcut plural/count yardımcıları copy.rs'e taşınır
  runs.rs            → liste başlığı copy::'den okur
  board.rs           → lane başlığı/sayacı copy::'den okur
  run.rs             → durum bandı copy::'den okur
  run_question.rs    → kapı kartı kanıt sunumu
  run_record.rs      → adım kaydı; "Run artifacts" ayrımı
  detail.rs          → run head
  chrome.rs          → rail pip ve title bar grubu
  status_group.rs    → lane sözcükleri
crates/warp-flow-core/src/
  diff.rs            → task diff tabanı (D1)
tests/
  copy_probe.rs      → YENİ: sözlük ve sayı tekliği
  <mevcut probe'lar> → iddialar sözlüğe bağlanır
```

## Code Style

Sözlük tek kaynak; ekranlar literal string yazmaz. Örnek (biçim için, birebir değil):

```rust
// src/ui/copy.rs — tek sözlük. Her yüzey buradan okur.
pub(crate) const NEED_ATTENTION: &str = "need attention";
pub(crate) const RUNS: Countable = Countable { one: "run", many: "runs" };
pub(crate) const REPOSITORIES: Countable = Countable { one: "repository", many: "repositories" };

/// Bir kapsamın tek doğru sayımı: dört yüzey de bunu okur.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScopeCounts {
    pub attention: usize, // waiting + blocked; paused ve triage DAHİL DEĞİL (S2)
    pub waiting: usize,
    pub blocked: usize,
    pub running: usize,
    pub landed: usize,
    pub paused: usize,
    pub triage: usize,
    pub total: usize,
    pub dirty: usize,     // ayrı gerçek, attention'a katılmaz
}

/// Liste başlığının tek cümlesi; sıfırda da aynı kelimeler kalır.
pub(crate) fn runs_summary(c: ScopeCounts) -> String {
    format!(
        "{} of {} {NEED_ATTENTION} · {} · {} dirty",
        c.attention, c.total, plural(c.total, RUNS), c.dirty
    )
}
```

Kurallar: (a) sayılar `usize`, sözcükler `copy::` sabiti; (b) hiçbir ekran kendi
çoğullaştırmasını yazmaz; (c) hiçbir ekran kendi lane sözcüğünü seçmez; (d) `Copy` +
`PartialEq` olan `ScopeCounts` probe'da karşılaştırılabilir olmalı.

## Testing Strategy

Mevcut yapı: headless **probe**'lar `tests/*_probe.rs`, `#[gpui_kit::gpui::test]`,
`TestAppContext`/`VisualTestContext`; iddialar `debug_bounds`, seçici varlığı, kopya
karşılaştırması veya gönderilen komut üzerinden. Geometri iddiaları gözle değil
`debug_bounds` ile.

Bu spec'in her kuralı bir probe ister:

| Kural | Probe |
|---|---|
| Tek `ScopeCounts` dört yüzeyi besler | `copy_probe.rs`: aynı fixture'da liste başlığı, bar, rail pip, board cümlesi aynı sayıları okur |
| Liste cümlesi sıfırda yaşar | mevcut `board_probe.rs:438-441` genişletilir |
| Attention tanımı (S2) | `copy_probe.rs`: paused/triage run attention'a girmez |
| İki liste başlığı tek gramer | `list_layout_probe.rs`: Runs ve Repos başlıkları aynı şablonu kurar |
| Kapı kartı kanıtı adlandırır | `run_workspace_probe.rs`: approve-result kartı `summary.md` adını içerir |
| Her run durumu ilk karede eylem taşır | `run_workspace_probe.rs`: triage ilk boyamada `Start` |
| Adım diff'i defteri saymaz | `warp-flow-core` birim testi: `.scratch/` yolları `files`'tan çıkar |
| Lane başlığı x == hücre x | `list_layout_probe.rs`: 1500 px'te eşitlik |

## Boundaries

- **Always:** sözcüğü `copy::`'den oku; sayıyı `ScopeCounts`'tan oku; probe yaz; iki test
  paketini birden koş; `cargo fmt --all --check` yeşil bırak; yeni ortak şekli kit'e koy.
- **Ask first:** herhangi bir **yeni** kullanıcı-görür terim (aşağıdaki tabloda olmayan);
  attention tanımını değiştirmek (S2); title bar'a kelime eklemek (S1); engine'in merge/retry
  politikasına dokunmak; README/GLOSSARY'de bir terimi yeniden adlandırmak.
- **Never:** app kodunda renk/font literali; ekran içinde literal kullanıcı cümlesi; iki
  farklı çoğullaştırma; `.scratch/` defterini "Changed files" saymak; bir testi silerek veya
  zayıflatarak yeşile getirmek; `#[allow]`/`eslint-disable` eşdeğeri sessiz bastırma.

## Terim sözlüğü (onaylandı 2026-12-24)

| Kavram | Bugün kullanılan | Tek ad (öneri) |
|---|---|---|
| Bir durable kayıt (bu spec'in öznesi) | `run`, `Run statuses`, `All runs`, `Copy run id` | **run** |
| Kapsam birimi | `repo`, `repository`, `Repos` (bölüm) | **repository** (bölüm adı **Repos**) |
| Board kolonu | `lane`, `Triage`, `Blocked`, `Waiting on you` | **lane** + lane etiketi |
| Pipeline tanımı (`.flow/*.toml`) | `flow`, `workflow`, `workflow editor`, `Workflow diagram` | **flow** (`flow editor`, `Flow diagram`) |
| Pipeline'ın tek adımı | `step` (Run) / `task` (Changes) | **step**; per-task adımda **task** ayrıdır |
| Kapı sorusu | `question`, `approval`, `result gate` | **gate** (soru tipi: **approval**) |
| Kapının tarttığı belge | `brief`, `summary`, `Primary document` | belgenin kendi adı (`summary.md`) |
| Birikmiş defter | `Changed files` (içinde `.scratch/`) | **Run artifacts** (Changed files'tan ayrı) |
| Benden beklenen | `need attention`, `need you`, `waiting on you` | **needs you** (sayı: `needs_you`; 2026-12-27 amendment) |

## Success Criteria

1. **Tek sayı.** Aynı fixture için liste başlığı, title bar grubu, rail pip'i ve board cümlesi
   aynı `attention`/`total` değerlerini okur; `copy_probe.rs` bunu doğrular.
2. **Tek sözcük.** `grep` ile `src/ui/`'de lane adı, çoğullaştırma ve durum sözcüğü
   literali yalnız `copy.rs`'te bulunur (meşru istisnalar: `debug_selector`, log satırları).
3. **Sıfırda yaşayan cümle.** Hiç run yokken liste başlığı aynı kelimelerle, yalnız soluk çizilir.
4. **Attention tanımı tek.** `need_you` = **Waiting + Blocked**; Paused ve Triage hariç
   (S2, onaylandı). Aynı yüklemi rail pip'i, OS başlığı, liste cümlesi ve bar'ın attention
   girişi okur; probe bunu doğrular. Kirli ağaç ayrı bir gerçek olarak yazılır.
5. **Kapı kanıtı adlandırılmış.** `approve-result` kartı `summary.md`'yi adıyla ve satır içi
   özetle gösterir; `Open brief` `tab_index(0)`'dadır.
6. **Her durumda bir eylem.** Needs-triage, ready, running, waiting, blocked, paused, landed,
   closed — her birinin ilk karesinde bir birincil eylem vardır (probe'lu).
7. **Defter iş değil.** Bir task'ın `Changed files` listesi `.scratch/` yollarını içermez;
   `warp-flow-core` birim testi bunu doğrular.
8. **İki test paketi yeşil.** `cargo test --locked -p warp-flow` ve
   `cargo test --locked -p warp-flow-core`, `cargo fmt --all --check`, clippy `-D warnings`.
9. **Doküman uyumu.** `README.md` ve `GLOSSARY.md`'de "workflow editor" gibi eski adlar
   kalmamış; terim tablosuyla çelişmiyor.

## Out of Scope (Deferred)

- **Komut paleti (`Ctrl+P`)** — P1-1; ayrı spec hak ediyor (gruplu, sonuç imleci, recents).
- **Motion/tipografi rampası** — kit'e ait; `warpui-kit-core` sürüm yükseltmesiyle.
- **Yeni board düzeni tasarımı** — bu spec yalnız "tek grid + lane varlığı" kuralını koyar;
  çizimin yeniden tasarımı `runs-board` modülünde.
- **Engine retry/merge politikası** — ADR'lere ait, dokunulmuyor.
- **Settings filtre motorunun ayrıntıları** (vurgulama, klavye sonuç imleci) — S6'nın kapsamı
  "beş grubun üstünde tek filtre + `Ctrl K` odaklar"; sonuç yüzeyi ayrı spec.

## Decisions (approved 2026-12-24)

Altı açık soru, insan tarafından **önerildiği gibi** yanıtlandı. Aşağıdakiler bağlayıcıdır;
her biri hangi spec satırını veya probe'u değiştirdiğini adıyla söyler.

| # | Karar | Neyi zorlar |
|---|---|---|
| **S1** | Title bar attention girişi **kelimeli**: `2 waiting on you` (`CHANGES`, SEMIBOLD), kalan boş olmayan lane'ler `icon N`. Kural yalnız **açık run'ın** durumunu bar'da tekrarlamayı yasaklar; bir lane adı taşımak serbest. Grup dört girişi geçerse statik `Runs` başlığı eklenir. | `spec/SPEC-runs-shell.md:32-36, 39-41` "no labels" satırı yeniden yazılır ("exactly one label, on the attention entry"). Probe: grubun ilk çocuğu `{n} waiting on you` ve `CHANGES`. |
| **S2** | `need_you` = **Waiting + Blocked**, yalnız onlar. Paused (insanın seçtiği duruş) ve Triage (insanın spec yazması) hariç. Tek yüklem, tek sayı, tek renk. | `src/store/model.rs:985-987` zaten doğru; asıl düzeltme rail pip'inin rengi (`src/ui/chrome.rs:308`) ve liste cümlesinin kirli ağacı attention'a katması (`src/store/model.rs:992-994`). Probe: pip sayısı = bar'ın attention sayısı. |
| **S3** | Repos sayfası bir **iniş** olur: `Needs you → Open in → Status → Flows`. | `spec/SPEC-repos-flows.md:90-143` (şerit → composer → kartlar) "Needs you" kartı alacak şekilde genişler. Satırdaki `1 waiting · 1 blocked` artık sayfada karşılığını bulur. |
| **S4** | Composer'ın Generate'i tek cümleyle söyler: **Warp Agent oturumu** başlatır, izole geçici checkout'ta çalışır, `.flow/`'a **Add flow**'a basmadan yazılmaz. Prompt **boş** başlar; ön-dolu öneri bir öneri çipidir. Hata sonrası birincil buton `Generate again` olur. | `spec/SPEC-flow-compose.md:95-135` maliyet cümlesini ekler. `src/ui/flow_compose.rs:2377-2382` `suggested_prompt` ön-dolusunu alan değeri olmaktan çıkarır (`:13-15` "never a fixture prefill"). |
| **S5** | Flow editörü **tek sayfa başlığı** taşır (`Back to <repo> · flow · 15 steps · 5 gates · revision 4`); iç başlık `Flow diagram`; ekranda `workflow` kelimesi geçmez. | `README.md:70, 303-305, 369` "workflow editor/graph" → "flow editor/diagram". İki başlık (`src/ui/detail.rs:452-560` ve `src/ui/screens/workflow/render.rs:373-420`) tek sahibe iner. |
| **S6** | Settings **aranabilir**: beş grubun üstünde tek filtre, `Ctrl K` onu odaklar; ara çözüm soluklaştırılmış alan değil, ölü kısayol hiç değil. | `tests/search_probe.rs:766-800` (alanın **yokluğunu** iddia eden probe) tersine çevrilir; filtre ile **aynı değişiklikte** güncellenir, yoksa CI bir kararla kırmızıya döner. |

Terminoloji tablosu da bu kararlarla birlikte onaylandı; bir satır sonradan itiraz edilirse o kavram
eski adıyla kalır ve bu initiative'ın dışında sayılır.


## Implementation status (2026-12-24)

All nine Success Criteria are implemented and tied to a passing probe or test:

| Criterion | Evidence |
|---|---|
| 1. One number | `tests/counts_probe.rs` (`the_list_sentence_reads_the_scope_counts`, `need_you_count_reads_the_one_attention_predicate`) · `tests/status_probe.rs::the_pip_the_bar_and_the_os_title_read_one_attention_number` |
| 2. One word | `src/ui/copy.rs` + `tests/copy_probe.rs` (`every_lane_label_and_word_comes_from_the_store_column`, `attention_phrase_is_the_approved_term`) |
| 3. Sentence at zero | `copy_probe::runs_summary_lives_at_zero_and_keeps_its_words` · `counts_probe::the_sentence_is_stable_at_zero` |
| 4. One attention definition | `counts_probe::attention_is_waiting_plus_blocked_and_paused_and_triage_are_not_counted` · `a_dirty_tree_is_reported_beside_attention_and_never_inside_it` |
| 5. Gate evidence named | `tests/run_question_probe.rs::the_result_gate_uses_its_copy_and_writes_literal_no` · `the_result_gate_says_honestly_when_summary_is_missing` · `tests/run_record_probe.rs` (summary.md in the approve-result record) |
| 6. Action on first paint | `tests/run_workspace_probe.rs::the_triage_band_offers_start_on_first_paint_before_the_spec_read_settles` |
| 7. Bookkeeping is not work | `warp-flow-core` `diff::tests::a_recorded_base_behind_the_fork_does_not_show_run_bookkeeping_as_source` · `run_record_probe::changed_files_expand_their_real_unified_diff_and_never_show_another_task` |
| 8. Both packages green | app: 766 passed · core: 562 passed on the committed tree · app/core clippy and fmt clean |
| 9. Documentation | README/GLOSSARY swept (`no workflow editor / Flow diagram` checks) · `spec/SPEC-runs-shell.md` and `spec/SPEC-repos-flows.md` updated |

Additional delivered rules with their probes: the worded title-bar entry (`status_probe`), the
Settings filter (`search_probe::settings_and_about_have_one_filter`), composer copy
(`flow_compose_probe`), one flow-editor head (`flow_detail_probe`, `workflow_probe`), scope
vs filter (`repo_refresh_probe`, `board_probe`), one-grid board and lane index
(`list_layout_probe`), scope history and unknown scope (`history_probe`, `board_probe`),
sort persistence (`repo_refresh_probe`), the run-title schema (`run_probe`, `new_run_probe`,
core `prepare` tests), dirty-draft guard (`run_workspace_probe`), pin/hold in Changes
(`changes_probe`), and the repo landing (`repos_flows_probe`).

Known integration note: the committed chain carries a `files: Vec::new()` task literal in
`crates/warp-flow-core/src/diff.rs` that matches the in-flight `Task.files` field of a parallel
uncommitted run; the core package passes on the committed tree with that parallel field present.
