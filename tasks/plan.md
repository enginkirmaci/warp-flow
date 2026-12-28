# Uygulama Planı: warp-flow — güven, kokpit ve akış olgunluğu

Kaynak denetimler: [UI/UX denetimi](../reports/product-review-2026-12-27/ui.md) ·
[Akış ve run yaşam döngüsü](../reports/product-review-2026-12-27/flows.md) ·
[Motor denetimi](../reports/product-review-2026-12-27/engine.md) ·
[Canlı UI notları](../reports/product-review-2026-12-27/live-ui.md) ·
[Dış araştırma](../reports/product-review-2026-12-27/research.md)

İnceleme tabanı: `bbea3f4` (v0.1.245), 2026-12-27. Durum (2026-12-28): Dalga 0, Dalga 1,
Dalga 2 ve Dalga 3 tamamlandı (3.1–3.4, 3.5a typed sorular, 3.5b PR merge modu).
0.10, 1.3 ve 1.8'in kabul kapsamı 2026-12-28'de
gerçekleşen işe göre daraltıldı; kalan işler [`todo.md`](todo.md) "Kalan işler"
başlığında toplandı. Tamamlanan önceki planlar arşivde:
[`runs-redesign-plan.md`](archive/runs-redesign-plan.md),
[`step-evidence-plan.md`](archive/step-evidence-plan.md),
[`repositories-plan.md`](archive/repositories-plan.md) ve
[`ui-language-plan.md`](archive/ui-language-plan.md).

## Genel bakış

warp-flow'un temel mimarisi ve dürüstlük disiplini sağlam: tek scheduler yazıcısı,
`.scratch/<slug>/` içinde markdown kayıt, koşu başına pinlenmiş flow, kanıttan ve çıkış
kodundan karar veren motor, otomatik onay yok, deterministik summary, merge barrier ve
yerel-first çalışma. İncelenen sürümde asıl değer bu ilkeleri bozmadan **güvenilirliği
kanıtlamak, kullanıcının "şu an ne yapmalıyım?" sorusunu ilk bakışta cevaplamak ve ilk
flow'u ilk run'a dönüştürmeyi kolaylaştırmak**.

Plan üç teslim dalgasıdır (Dalga 0–2) ve Dalga 3'te dayanıklılık/platform işleri
vardır; 2026-12-28 itibarıyla Dalga 3'ün tamamı (3.1–3.4, 3.5a typed sorular,
3.5b PR merge modu) uygulandı. Her dalga kendi başına teslim edilebilir; bir sonraki dalganın yeni ürün
yatırımları, öncekinin P1 doğruluk/erişilebilirlik işleri kapanmadan başlamaz.

**Tek cümlelik plan:** önce motorun "tamam" dediğine güvenmeyi sağla ve yalan söyleyen
arayüz durumlarını düzelt; sonra koşuyu anlatan bir kokpit (timeline, review delta,
bulgular, kanıt) ve klavye-öncelikli gezinme ekle; sonunda flow yazmayı ve ilk kurulumu
güvenli ve kısa yap.

## Hangi bulgu hangi kararı doğuruyor?

Denetimlerde **motor** 7 doğrulanmış kusur ve 11 risk, **UI** 14, **akış** 18 bulgu
üretti. Ayrıntı ve satır kanıtları raporlarda. Planı yönlendiren özet:

| # | Bulgu (kanıt) | Etki | Plan karşılığı |
|---|---|---|---|
| 1 | `push = true` iniş sonrası kaybolabiliyor; kullanıcı remote'a gitmemiş bir koşuyu tamam sanıyor (EN-01) | Yüksek — sessiz veri kaybı | 0.1 |
| 2 | Aynı branch adı yeniden kullanıldığında eski `Flow-Branch` kaydı yeni boş görevi "merged" sayabiliyor (EN-02) | Yüksek — sahte tamamlanma | 0.1 |
| 3 | Gate önbelleği "bir gate bu ağacı geçti" diyor; merge "merge'ün tüm gate'leri bu ağacı geçti" diye okuyor (EN-04) | Yüksek — ölçülmemiş ağaç merge'lenebilir | 0.2 |
| 4 | Checkout `main` değilse ilk oturumlardan sonra merge'de patlıyor; issue commit'leri sessizce atlanıyor (EN-03) | Yüksek — boşa oturum + kayıt sapması | 0.3 |
| 5 | Gate çıktıları, transcript'ler ve `[env]` değerleri `.scratch`'e ve commit'e düz metin olarak yazılıyor (RSK-02) | Yüksek — sır sızıntısı | 0.5 |
| 6 | Kanıt/oturum dosyaları güven sınırı; oturumlar `resolved`, cevap, pin ve `run.md` yazabiliyor (RSK-01) | Yüksek — prompt injection invariant'ları aşındırır | 3.1 (ADR) |
| 7 | Flow kaydetmek `.flow/`'u kirletiyor; sonra aynı repodaki paused/blocked/waiting/held run'lar resume edilemiyor (FL-04) | Yüksek — yazarın kendi eylemi koşuyu kilitliyor | 0.9 |
| 8 | Akışsız repoda ilk flow'a yalnız Warp Agent composer'ından ulaşılıyor; manuel editör kapalı; `New run` ise başlamayacak bir run yaratıyor (FL-01, FL-02, UI-08) | Yüksek — ilk kullanım çıkmazı | 0.7, 2.1 |
| 9 | Held result `Resume` öneriyor ve gate'i "done" sayıyor (FL-07) | Yüksek — dürüstlük ihlali | 0.6 |
| 10 | Adım silmek açık bağımlılıkları boşaltıp bağımlıları root yapıyor; onay/geri alma yok (FL-05) | Yüksek — sessizce değişen graph | 0.9 |
| 11 | Yeni harness adımı policy dışında kalıp tam yetkiyle çalışabiliyor; policy'li adımı silmek Save'i engelliyor (FL-06) | Yüksek — güvenlik sınırı aşınıyor | 2.4 |
| 12 | 940–1500 px'te `New run`/`Refresh` kayboluyor, title bar çakışıyor; yedi lane'in attention lane'leri ekran dışında (L-01, L-02, L-05, UI-07) | Yüksek — ana eylem ve attention görünmez | 0.8, 1.7 |
| 13 | "Waiting on you" blocked'ı da sayıp aynı koşuyu ikinci kez gösteriyor; "Needs attention" bir yerde repo, bir yerde run sayıyor (L-03, L-04, UI-10, UI-16) | Orta/Yüksek — sayılara güven azalır | 0.8 |
| 14 | Akış editöründe kaydedilmemiş değişiklik navigasyonda kayboluyor; Save adım inspector'ında; Ctrl+S yok (UI-05) | Orta/Yüksek — iş kaybı | 0.9 |
| 15 | Klavye/ekran okuyucu chrome, listeler, menüler ve toast'larda yarım (UI-01–04) | Yüksek — erişilebilirlik | 0.10, 1.5 |
| 16 | Çapraz bölüm arama/komut paleti yok; Ctrl+K yalnız mevcut bölümü filtreliyor (UI-06) | Orta/Yüksek — çoklu repo gezinme maliyeti | 1.6 |
| 17 | Koşu geçmişi tek zaman çizelgesi değil; review delta'sı, bulgu rayı ve deneme karşılaştırması UI'da yok; gate çıktısı son 20 satırla sınırlı (UI-14, araştırma) | Yüksek — koşuyu anlama ve inceleme | 1.1–1.3 |
| 18 | Çalışan oturumun başlangıcı/geçen süresi görünmüyor; "bir run per repo" sınırı Start'a basınca anlaşılıyor (FL-10, FL-15) | Orta — belirsizlik | 0.6, 1.8 |
| 19 | Görev başına skip/retry-from-step yok; abandon/held sonrası debris için `gc`/görünüm yok; akış lifecycle (rename/duplicate/delete/import/export) yok (FL-09, FL-11–13) | Orta | 1.4, 2.5, 3.3 |
| 20 | Headless CLI yalnız mevcut issue'yu çalıştırıyor; create, flow, lifecycle ve review eylemleri app'te (FL-14) | Orta — otomasyon | 3.4 |

## Neyi koruyoruz

Bu plan aşağıdaki sözleşmeleri **gevşetmez**; yeni yüzeyler bunların üzerine kurulur:

- **Tek gerçek kayıt:** kalıcı durum yalnız hedef repodaki `.scratch/<slug>/` markdown'ı.
  Timeline, bulgu rayı, deneme karşılaştırması ve palet türetilmiş görünümlerdir; ikinci
  bir veritabanı, UI'da kalıcı durum veya run dışı kayıt eklemez. Gate'in tam log'u da
  issue klasörüne eklenen bir deneme artefaktıdır, yeni bir store değil.
- **Motor model çağırmaz:** yargı gerektiren iş oturumda; durum kararı dosya ve çıkış
  kodundan. AI, yalnız açık eylemlerde (Generate, Edit with Agent, Explain) çalışır.
- **Otomatik onay yok:** iki insan kapısı açık kalır; timeout, "approve all", sessiz
  devam veya kısayolla onay eklenmez. Held result'ın tek çıkışı **Approve result**'tır.
- **Pinlenmiş graph kutsaldır:** bir run başladığı revizyonu kullanır; editörün
  değişikliği yalnız sonraki run'lara ulaşır. Stale-pin görünürlüğü bir bilgi katmanıdır,
  run'ı sessizce yeni revizyona taşımaz.
- **Merge barrier ve yerel-first:** merge uçuştaki işleri bekler; kuyruk dirty checkout'ta
  başlamaz; push/PR açık tercih olmadan zorunlu hale getirilmez.
- **Dürüstlük:** olmayan yaş, süre, maliyet, PR veya "done" gösterilmez. Eksik kanıt bir
  cümledir. `skipped` asla `done` değildir.
- **Zaten güçlü olanlar:** tek scheduler yazıcısı, atomic yazım, config'den bağımsız
  replay, per-attempt evidence, gate sonuçlarını onay kartında gösteren gate receipt'ler,
  triage editörünün dirty-draft disiplini, run workspace'in çalışan düzeni, tek eylem
  tablosu (`actions::Plan`) ve mevcut erişilebilirlik kazanımları. Bunları yeniden
  tasarlamıyoruz; eksik kalan yerlere aynı disiplini taşıyoruz.

## Dış örnekler — neyi ödünç alıyoruz, neyi almıyoruz

Araştırma raporu 20+ ürün/deseni birincil kaynaklarla inceledi. Planı besleyen desenler:

| İhtiyaç | Örnek | warp-flow'a uyarlama — ve alınmayan |
|---|---|---|
| Koşuyu tek zaman çizelgesinde anlama | [Temporal Web UI](https://docs.temporal.io/web-ui) (History: Timeline/Compact/JSON), [Airflow UI](https://airflow.apache.org/docs/apache-airflow/stable/ui.html), [LangSmith traces](https://docs.langchain.com/langsmith/view-traces) | Run tab'ine Timeline/Compact/Raw görünümü; kayıttan türetilir, seçim adımı seçer. Canlıya müdahale, reset, mark-success alınmaz. |
| Deneme ve tekrar kapsamı | [GitHub re-run](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/re-run-workflows-and-jobs) (önceki denemeler kalır, bağımlılar yeniden koşar), [Dagster retries](https://dagster.io/docs/deployment/execution/run-retries), [Claude Code checkpoint limits](https://code.claude.com/docs/en/checkpointing) | Deneme geçmişi karşılaştırılır; Retry/Restart/Restore öncesi "neyi yeniden kullanır, neyi atar" özeti. Otomatik "reuse outputs" veya restore güveni alınmaz. |
| İncelemede tüm branch'i değil farkı görme | [Devin Review](https://docs.devin.ai/work-with-devin/devin-review) (son incelenen commit + yeni commit sayısı, bulgu yaşam döngüsü), [Codex review](https://help.openai.com/en/articles/20001552-review-pull-requests-with-codex) (önce özet/fark, sonra bulgular/kanıt) | Changes sekmesine review delta bandı ve `findings/` + review artefaktlarından beslenen bulgu rayı; bulguya "invalid" ancak motor eylemiyle yazılır. AI bulguları gerçek sayılmaz. |
| Attention'ı gürültüsüz yönetme | [Linear Triage](https://linear.app/docs/triage) / [Inbox](https://linear.app/docs/inbox) (J/K kuyruğu), [VS Code notifications](https://code.visualstudio.com/api/ux-guidelines/notifications) (gürültüyü azalt, birleştir), [GitHub environments](https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments) (sonuçları açıkça söyle) | Bekleyen/blocked koşuları tek "needs you" kavramı ve klavyeyle gezilebilir kuyruk yapar; toast'ları birleştirir, erişilebilir ve kaçırılmayan hale getirir. Batch onay, timeout, otomatik onay alınmaz. |
| Klavyeyle hızlı gezinme | [Raycast Action Panel](https://manual.raycast.com/action-panel), [Linear Search](https://linear.app/docs/search), [VS Code command palette](https://code.visualstudio.com/api/ux-guidelines/command-palette), [Zed](https://zed.dev/docs/command-palette) | Tek global komut paleti (run/repo/flow/bölüm/eylem) ve seçili öğe için bağlamsal eylem paneli; motorun izin verdiği eylemler, yıkıcı olanlar işaretli. Kısayolla onaysız merge alınmaz. |
| Akışı düzenlerken güvenli geri bildirim | [GitLab pipeline editor](https://docs.gitlab.com/ci/pipeline_editor/) (yazarken doğrulama + düzeltme ipuçları), [n8n dirty nodes](https://docs.n8n.io/build/understand-workflows/understand-executions/understand-dirty-nodes), [Airflow Versions](https://airflow.apache.org/docs/apache-airflow/stable/ui.html) (çalışmayı etkileyen değişikliği ayırma) | Editörde canlı doğrulama, pin revizyonu / repo revizyonu farkı, yürütmeyi etkileyen değişikliklerin ayrı gösterimi, undo/last-saved. Editörden canlı run'ı değiştirmek veya "run this node" alınmaz; read-down semantiği korunur. |
| İnsan girdisini tipli ve kayıtlı tutma | [LangGraph interrupts](https://docs.langchain.com/oss/python/langgraph/interrupts), [Dify Human Input](https://docs.dify.ai/en/cloud/use-dify/nodes/human-input), [GitHub approvals](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/review-deployments) | `select`/`multi`/`text` soru tipleri motor-yazılı dosya ve tipli form olarak; ADR-0034 ile uygulandı (3.5a). Tek yanıt kesin; timeout ile devam yok. |
| Kodlama ajanı ürünlerinde ilerleme ve artefakt | [Codex Cloud](https://help.openai.com/en/articles/20001545-using-codex-cloud), [OpenHands](https://docs.openhands.dev/openhands/usage/agent-canvas/conversations), [Linear Activity](https://linear.app/docs/initiative-and-project-updates) | Canlı oturum başlangıcı/geçen süre ve salt-okunur durum; log/transcript'ten önce yapılandırılmış kanıt. Mid-run steering sohbeti veya ajanın kendi başına merge'ü alınmaz. |

Anti-pattern'ler (araştırmadan): onay yorgunluğu/rubber-stamp, timeout'lu onay, auto-approve,
log çöplüğü (özet/annotation yerine ham log), graph spaghetti veya serbest edge çizimi,
geçmişi yeniden yazmak, mid-run steering, AI triage/verdict'in kaydın önüne geçmesi.
Bunlar bizim invariant'larımızla da çelişir.

## Mimari kararlar

- **D1 — Doğruluk önce.** Yeni ürün yüzeyleri, P1 motor doğruluk işleri (Dalga 0) ve
  yanıltıcı durumlar kapanmadan başlamaz. Yeni özellik, düzeltilmemiş bir yanlış
  "tamam"ın üstüne kurulmaz.
- **D2 — Türetilmiş görünüm, yeni kalıcı durum yok.** Timeline, bulgu rayı, deneme
  karşılaştırması ve review delta; `run.md`, `attempts/`, `findings/`, `review-NN.md` ve
  git'ten türetilir. UI'a özgü seçim/filtre/scroll oturumluktur; sadece "son görünüm"
  gibi küçük bir kullanım kolaylığı settings'e yazılabilir. Gate tam log'u issue
  klasöründe bir deneme artefaktıdır.
- **D3 — Tek terim, tek sayı, tek eylem tablosu.** Attention sayıları `ScopeCounts`'tan;
  etiketler `copy`'den; eylemler `actions::Plan`'dan gelir. Repo scope sayısı ile run
  attention sayısı aynı kelimeyi kullanmaz; birim (repo/run) etikette yazar.
- **D4 — Düzenleme sessizce semantiği değiştiremez.** Adım silme bağımlılıkları devralır
  (veya onay ister); policy, flow'un harness adımlarıyla senkron kalır ya da Save engellenir;
  `REPLACE:` komutları doğrulanmadan geçmez; kaydedilmemiş değişiklik navigasyonda kaybolmaz.
- **D5 — Klavye ve ekran okuyucu birinci sınıf.** Yeni yüzeyler Tab/ok/Enter/Space/Esc,
  görünür odak, aria etiketleri, yaşam bölgeleri ve odak iadesiyle gelir; testleri de
  gelir. Fare kısayolu kalan bir birincil eylem kabul edilmez.
- **D6 — Dış desenleri uyarlarız, kopyalamayız.** Onaysız aksiyon, onay zaman aşımı,
  otomatik merge, engine LLM, mid-run chat ve ikinci bir state store yok.

## Görev listesi

### Dalga 0 — Önce doğruyu söyle (P1 düzeltmeler + hızlı kazanımlar)

- [x] **0.1 — Merge, push ve iniş kimliği** (`engine-merge-truth`)
  - **Amaç:** push'u geri alınamaz bir yan etki olmaktan çıkarıp kaydedilmiş, yeniden
    denenebilir bir yükümlülük yapmak; iniş tespitini branch adına değil gerçek commit
    kimliğine bağlamak; amend yarışını kapatmak. (EN-01, EN-02, RSK-09)
  - **Kabul:** `push = true` ile local squash inişinden sonra çökme/resume remote'u eşitler;
    push hatası retry ile düzelir ve run ancak push tamamlanınca "merged" der; aynı adla
    yeniden yaratılan boş branch "AlreadyMerged" sayılmaz; `fold_ledger_into` HEAD'i
    stage sonrası yeniden doğrular ve path-limited amend yapar.
  - **Doğrulama:** bare remote'lu runner testleri (crash→resume→push; fail→retry→push),
    branch reuse + `Flow-Tip` uyumsuzluğu, amend yarışı; `cargo test --locked -p warp-flow-core`
    ve `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings`.
  - **Dosyalar:** `crates/warp-flow-core/src/merge.rs`,
    `crates/warp-flow-core/src/run/merge.rs`,
    `crates/warp-flow-core/src/run/merge/tests.rs`,
    `crates/warp-flow-core/tests/merge_probe.rs`. **Bağımlılık:** yok. **Efor:** M.

- [x] **0.2 — Gate kanıt önbelleği** (`engine-gate-proof`)
  - **Açıklama:** Önbelleği "bu ağaçta geçmiş gate kümesi + flow revizyonu + komut özeti"
    kimliğiyle tutmak; merge yalnız kendi gate kümesinin tamamı o ağaçta geçtiyse atlasın;
    cleanup temizlesin. (EN-04)
  - **Kabul:** `code→lint→review`, `code→test→merge` senaryosunda `lint` önbelleği
    yenilerken `test` ölçülmeden merge edilemez; farklı flow revizyonu/komut önbelleği
    geçersizdir; mevcut merge probe'u "eksik gate atlanır"ı değil "tam küme gerekir"i
    kanıtlar.
  - **Doğrulama:** yeni `merge_probe` stale-gate testi; core testleri + clippy.
  - **Dosyalar:** `crates/warp-flow-core/src/merge.rs`,
    `crates/warp-flow-core/src/run/steps.rs`,
    `crates/warp-flow-core/src/run/merge.rs`,
    `crates/warp-flow-core/tests/merge_probe.rs`. **Bağımlılık:** yok. **Efor:** S/M.

- [x] **0.3 — Başlama ön kontrolü** (`engine-start-preflight`)
  - **Açıklama:** İlk oturumdan önce checkout'un `main` üzerinde ve detached olmadığını
    doğrulamak; aksi halde açık bir hatayla başlamayı reddetmek. `.scratch` ignore
    edilmemişse erken uyarı. (Farklı bir ana dal desteği bu görevin kapsamı dışında;
    şimdilik `main` dışı checkout erken ve anlaşılır bir hata olarak durur.)
  - **Kabul:** feature branch/detached HEAD'de `Start` hiçbir oturum çağırmadan reddedilir
    ve nedenini/çözümünü söyler; mevcut dirty-check korunur; testler. (EN-03, FL-03)
  - **Doğrulama:** feature-branch/detached preflight testi (oturum çağrısı yok),
    `prepare`/`state` testleri, core + app testleri.
  - **Dosyalar:** `crates/warp-flow-core/src/prepare.rs`,
    `crates/warp-flow-core/src/run/state.rs`,
    `crates/warp-flow-core/src/run/merge.rs`,
    `crates/warp-flow-core/tests/run_probe.rs`,
    `crates/warp-flow-core/tests/merge_probe.rs`. **Bağımlılık:** yok. **Efor:** S.

- [x] **0.4 — Kayıt tutarlılığı** (`engine-record-consistency`)
  - **Açıklama:** Summary başlığı ile run başlığı aynı çözümleyiciyi kullansın; deneme
    kimliği (edge turu / budget / attempt) satır, repair ve evidence'ta ayrışsın ve
    `attempts/` dosya adlarıyla eşleşsin; `running:` yalnız canlı kilit sahibi varken
    inanılsın. (EN-06, EN-07, RSK-06)
  - **Kabul:** front-matter `title:` summary'de kazanır; iki edge turu farklı tur kimliği
    taşır; çökme sonrası stale `running:` review eylemlerini kilitlemez; testler.
  - **Doğrulama:** core testleri; `review_probe`, `run_probe`.
  - **Dosyalar:** `crates/warp-flow-core/src/summary.rs`,
    `crates/warp-flow-core/src/run/graph.rs`,
    `crates/warp-flow-core/src/run/steps.rs`,
    `crates/warp-flow-core/src/run/session.rs`,
    `crates/warp-flow-core/src/review.rs`,
    `crates/warp-flow-core/src/run/state.rs`. **Bağımlılık:** yok. **Efor:** S/M.

- [x] **0.5 — Kayıt temizliği ve sırlar** (`engine-secret-hygiene`)
  - **Açıklama:** Gate çıktısı, transcript ve `[env]` değerleri yazılmadan önce ortak
    redaktörden geçsin; harness prompt'una env değerleri değil yalnız anahtarlar gitsin;
    gate çıktısı/transcript'in commit'lendiği README'de açıkça yazılsın. (RSK-02)
  - **Kabul:** token/password/private-key içeren gate çıktısı, transcript ve env kayıtta
    maskeli; prompt'ta env değeri yok; mevcut kayıtlar geriye dönük değiştirilmez;
    testlerde sahte sırların hiçbiri çıktıda yok. (Redaksiyon heuristik: garanti değil,
    bu yüzden "secret'ı `[env]`'e koymayın" dokümantasyonu da şart.)
  - **Doğrulama:** redaction birim testleri + evidence/session testleri; core + app.
  - **Dosyalar:** `crates/warp-flow-core/src/evidence.rs`,
    `crates/warp-flow-core/src/session.rs`,
    `crates/warp-flow-core/src/gate.rs`,
    `crates/warp-flow-core/src/run/steps.rs` (prompt env), ortak redaction yardımcısı,
    README. **Bağımlılık:** yok. **Efor:** S/M.

- [x] **0.6 — Dürüst run durumu** (`ui-honest-run-state`)
  - **Açıklama:** Held result'ı ayrı ve doğru bir durum yapmak: yalnız **Approve result**,
    `Resume` yok, gate "done" sayılmaz. Bir repoda başka run sürerken `Start`'ı pasif
    gösterip nedeni söylemek; aynı anda iki run başlatılamayacağını tıklamadan önce
    göstermek. (FL-07, FL-15)
  - **Kabul:** held run hiçbir yüzeyde Resume önermez; rail/sayaç result gate'i done
    saymaz; Approve result held'i temizler ve cleanup'a devam eder; busy repo'da Start
    disabled + "waiting for run X" gerekçesi; probe'lar.
  - **Doğrulama:** `run_probe`, `run_question_probe`, `changes_probe`, `actions` unit testleri.
  - **Dosyalar:** `src/ui/actions.rs`, `src/ui/run.rs`, `src/store/views.rs`, `src/host.rs`,
    probe'lar. **Bağımlılık:** 0.3 (busy/preflight bilgisi). **Efor:** S/M.

- [x] **0.7 — İlk flow ve akışsız repo kapısı** (`flow-first-onramp`)
  - **Açıklama:** Akışsız repoda Repos'tan manuel "varsayılan menüden oluştur" ve
    "boş/örnekten oluştur" yolunu açmak; Warp Agent zorunluluğunu kaldırmak. `New run`
    çözülebilir bir flow yoksa run yaratmasın; kullanıcıyı flow oluşturmaya götürsün.
    (FL-01, FL-02, UI-08)
  - **Kabul:** sıfır flow'lu repo'da Agent olmadan editör açılır ve ilk flow kaydedilir;
    çoklu flow + default yoksa belirsiz unpinned run yaratılmaz; New run'daki yanıltıcı
    "Start resolves the repository default" metni kalkar; README doğru yolu anlatır.
  - **Doğrulama:** `flow_compose_probe`, `new_run_probe`/`workflow_probe`, yeni
    repo-flow probe'u; app testleri.
  - **Dosyalar:** `src/ui/repo_flows.rs`, `src/ui/window.rs`, `src/ui/new_run.rs`,
    `src/ui/flow_compose.rs`, `src/ui/screens/workflow.rs`, `README.md`. **Bağımlılık:** yok. **Efor:** S/M.

- [x] **0.8 — Attention dili ve dar pencere** (`ui-attention-narrow`)
  - **Açıklama:** Tek bir "needs you" kavramı (Karar 1: Waiting + Blocked), yanlış
    "waiting on you" etiketi ve çift sayım düzeltmesi; repo scope sayacına birim/ayrı
    ad; lane'lere tooltip/aria. 1180 px altında `New run`/`Refresh`'ı her zaman erişilir
    yapmak; title bar'ı önceliklendirerek daraltmak (aile linkleri → menü, arama → ikon,
    status → popover); liste toggle'ının auto-fold'u ezebilmesi. (L-01–L-04, UI-10, UI-16)
  - **Kabul:** board/title/list/repo dört yüzeyi aynı sayı ve kelimeleri kullanır;
    Waiting=0/Blocked=1'de "1 needs you" ve tek blocked ikonu; 940×520'de New run ve
    Refresh görünür/erişilebilir, title bar çakışmaz; `Ctrl+\` listeyi gösterebilir.
  - **Doğrulama:** `status_probe`, `list_layout_probe`, `search_probe`, yeni 940 px
    probe'u; canlı kontrol. **Dosyalar:** `src/ui/status_group.rs`, `src/ui/chrome.rs`,
    `src/ui/window.rs`, `src/ui/runs.rs`, `src/store/model.rs`, `src/ui/copy.rs`,
    probe'lar. **Bağımlılık:** yok (Karar 1 alındı). **Efor:** M.

- [x] **0.9 — Güvenli flow düzenleme hızlıları** (`flow-edit-guards`)
  - **Açıklama:** Kaydedilmemiş editör değişikliklerini her navigasyonda korumak;
    sayfa düzeyinde Save + `Ctrl+S`; Save'in `.flow/` kirliliğinin hangi canlı run'ları
    bloke edeceğini söylemesi; New run'da dirty durumu; adım silmede bağımlılıkları
    devralma (veya açık onay) + son kayda dönüş; `REPLACE:` gate'lerini Add/Save/enable
    öncesi reddetmek. (UI-05, FL-04, FL-05, FL-08)
  - **Kabul:** Back/flow değiştirme/bölüm değiştirme dirty editörde Save/Discard/Cancel
    sorar; `Ctrl+S` kaydeder; Save uyarısı etkilenecek run'ları adlandırır; adım silmek
    `review`'u root yapmaz; `REPLACE:` komutlu graph kaydedilemez/eklenemez; probe'lar.
  - **Doğrulama:** `workflow_probe`, `flow_compose_probe`, `new_run_probe`, core
    validation testleri. **Dosyalar:** `src/ui/screens/workflow.rs` + `workflow/*.rs`,
    `src/ui/new_run.rs`, `src/ui/flow_compose.rs`, `crates/warp-flow-core/src/graph.rs`,
    testler. **Bağımlılık:** 0.3 (dirty/preflight ortak API). **Efor:** M.

- [x] **0.10 — Bildirim, etiket ve doküman dürüstlüğü** (`ui-notice-copy`)
  - **Açıklama:** Toast'ları canlı bölge, odaklanabilir/kapatılabilir, hover/focus'ta
    zamanlayıcısı duran hale getirmek (ayrı "son olaylar" geçmişi paneli 2026-12-28'de
    Kalan işler'e ayrıldı). Görünür "workflow"/"Template" adlarını flow'a çevirmek;
    README'yi güncellemek (ekran görüntüleri Kalan işler'de); "Back to repositories"
    gibi yanlış yönlendiren etiketleri düzeltmek; About'a geri dönüş eklemek.
    (UI-04, UI-11, UI-15)
  - **Kabul:** ekran okuyucu bildirimi duyurur; 8 sn sonra kaybolmaz veya odakta durur;
    eski kelimeleri kopya testi reddeder; README günceldir; Settings→About'tan geri
    dönüş vardır. (2026-12-28 amendment: iki ekran görüntüsünün yenilenmesi ve ayrı
    "son olaylar" geçmişi paneli bu maddeden çıkarıldı; ikisi de `todo.md` "Kalan
    işler" listesinde açık.)
  - **Doğrulama:** toast probe'u, copy testi, `search_probe`, canlı ekran okuyucu kontrolü.
  - **Dosyalar:** `src/ui/window.rs`, `src/ui/chrome.rs`, `src/ui/repo_flows.rs`,
    `src/ui/run_rail.rs`, `src/ui/changes_model.rs`, `src/ui/flow_compose.rs`, README,
    `docs/screenshots/`. **Bağımlılık:** yok. **Efor:** S/M.

### Checkpoint 0A — Motor güveni (0.1–0.5 sonrası)

- [x] Core testleri + clippy + fmt yeşil; her EN/RSK için adlandırılmış regresyon probe'u.
- [x] Push/branch/gate-cache senaryoları gerçek git fixture'larıyla kanıtlandı; redaction
  testleri sahte sırların hiçbirini kayıtta bırakmıyor.
- [x] Hiçbir invariant gevşetilmedi (force push, otomatik onay, dirty bypass yok).

### Checkpoint 0B — Dürüst arayüz (0.6–0.10 sonrası)

- [x] 940×520 ve 1500×960'da temel eylemler erişilebilir; başlık çubuğu çakışmıyor.
- [x] Held/busy/no-flow/dirty/REPLACE vakaları yanıltıcı eylem veya mesaj göstermiyor.
- [x] App + core testleri, clippy, fmt yeşil; canlı kısa tur tamamlandı.
- [x] Ürün kararları 1–4 plana işlendi (kullanıcı kararı, 2026-12-27).

> **Uygulama notu — 2026-12-27:** Dalga 0 uygulandı ve doğrulandı (core 550 + probe'lar,
> app 334 + tüm probe'lar, iki clippy, iki fmt yeşil). Bilinen küçük kalanlar:
> `docs/screenshots/run.png` ve `workflow.png` bu turda yenilenmedi; uygulama içi
> bildirimler 3 kalıcı kartlık oturumluk geçmiş tutuyor, ayrı bir "son olaylar" paneli
> yok; `.scratch` ignore uyarısı artık doctor'da (`scratch-ignored`/`scratch-not-ignored`)
> ve app Preflight bandı ile `warp-flow-cli doctor` yüzeyinde gösteriliyor; merge satırı
> için Retry sonrası tur kimliği ve başarılı merge'ten sonra
> `flow: done` commit'inin push edilmemesi engine-records notundaki açık risklerdir.


### Dalga 1 — Run'ı anla ve yönet (kokpit)

- [x] **1.1 — Run defteri / zaman çizelgesi** (`run-ledger`)
  - **Amaç:** Run tab'ine `run.md` + `attempts/` + evidence'tan türetilen kronolojik bir
    Timeline (ve Compact/Raw) eklemek: adım başlangıçları, süreler, beklemeler, gate
    sonuçları, sorular, turlar, merge'ler; olaya tıklamak ilgili adımı seçer. Yeni kalıcı
    durum yok. (UI-14'ün tam log'u ayrı; EN-07 kimliği 0.4'ten gelir.)
  - **Kabul:** tamamlanmış, bloklu, paused ve held bir run için timeline gerçek kayıttan
    doğar; her satır bir artefakta/adıma atlar; yok olan veri için "—" veya açıklama;
    zaman çizelgesi seçimi run'ın seçili adımıyla senkron; probe'lar.
  - **Örnek:** Temporal History, Airflow task view, GitHub önceki denemeler.
  - **Dosyalar:** yeni/türetilmiş timeline okuyucusu (core veya `src/store`),
    `src/ui/run.rs`, `src/ui/run_record.rs`, `src/ui/run_rail.rs`, probe'lar.
    **Bağımlılık:** 0.4. **Efor:** M/L.

- [x] **1.2 — Review delta, bulgular ve deneme karşılaştırması** (`review-desk-delta`)
  - **Amaç:** Changes'i bir "review kokpiti" yapmak: "son incelenen commit + N yeni
    commit" bandı; `review-NN.md` ve `findings/NN.md`'den bulgu rayı (dosya/satır/tur);
    aynı adım Görev/denemenin önceki ve yeni evidence'ını yan yana karşılaştırma.
    Bulgu durumları motordan gelir; AI özeti gerçek sayılmaz.
  - **Kabul:** delta bilgisi review artefaktındaki HEAD'den türetilir; bulgular
    dosya/satır/turla listelenir ve ilgili diff'e gider; attempt compare iki arşivi
    yan yana gösterir; post-merge kısıtı tıklamadan önce açıklanır (FL-09).
  - **Örnek:** Devin Review, Codex review sırası, GitHub job summaries/annotations.
  - **Dosyalar:** `src/ui/changes_model.rs`, `src/ui/screens/changes.rs`,
    `src/ui/review_modal.rs`, `src/ui/run_record.rs`, `src/ui/task_read.rs`, engine
    review okuyucuları, probe'lar. **Bağımlılık:** 1.1 (adım/tur seçimi). **Efor:** M/L.

- [x] **1.3 — Tam gate kanıtı ve kanıt-önce sunum** (`gate-evidence-full`)
  - **Amaç:** Gate çıktısını issue klasöründe bir deneme artefaktı olarak tam (veya
    açıkça sınırlı, örn. 2 MB) saklamak; Run/Changes'ta son 20 satır yerine özet + tam
    log'a açma/kopyalama; explain context'ine tam log'u değil bağlantıyı koymak. (UI-14)
  - **Kabul:** başarısız bir gate'in tam çıktısı UI'dan açılır/kopyalanır; eski run'lar
    için mevcut 20 satır fallback'i korunur; log'lar redaksiyondan geçer (0.5); probe'lar.
    (2026-12-28 kapsam notu: bu kabul gate adımları için karşılanır; merge adımının
    satır-içi gate'leri ve gate timeout'ları için tam log artefaktı `todo.md`
    "Kalan işler" listesinde açıktır.)
  - **Dosyalar:** `crates/warp-flow-core/src/gate.rs`,
    `crates/warp-flow-core/src/evidence.rs`,
    `crates/warp-flow-core/src/run/session.rs`, `src/ui/run_record.rs`, probe'lar.
    **Bağımlılık:** 0.5. **Efor:** M.

- [x] **1.4 — Yeniden deneme kapsamı ve yönlendirme** (`retry-scope`)
  - **Amaç:** Retry/Restart from code/Restore last good ve Approve result öncesi neyin
    yeniden kullanılacağı, neyin atılacağı ve hangi adımların etkileneceğini gerçek
    graph'tan türetip onay diyaloğunda göstermek; merge sonrası review kısıtını doğru
    anlatmak; per-task skip gibi yeni yetenekler için ADR tetiği bırakmak. (FL-09, araştırma)
  - **Kabul:** onay diyaloğu etkilenen adımları ve diskte ne kalacağını söyler; "pinned
    flow'a edge ekle" gibi uygulanamaz öneri kalkar; hiçbir eylem onaysız çalışmaz.
  - **Dosyalar:** `src/ui/review_modal.rs`, `src/ui/screens/changes.rs`, `src/ui/actions.rs`,
    `crates/warp-flow-core/src/review.rs` (mesajlar), probe'lar. **Bağımlılık:** 0.6, 1.2.
    **Efor:** S/M.

- [x] **1.5 — Klavyeyle tam kabuk ve listeler** (`keyboard-complete`)
  - **Amaç:** Rail, Back, liste toggle, status popover, Changes dosya rayı, Documents
    listesi, Settings grupları, ⋯/review menüleri, composer öneri/çipler ve toast'ları
    gerçek odak durakları ve Enter/Space ile çalışır hale getirmek; `aria-disabled`,
    görünür odak ve odak iadesi. (UI-01, UI-02, UI-03)
  - **Kabul:** fare olmadan Runs→Repos→Settings, run açma, dosya/seçenek değiştirme,
    menü açma/kapama, onay diyaloğu ve toast kapatma mümkün; AT-SPI/Tab probe'ları.
  - **Dosyalar:** `src/ui/chrome.rs`, `src/ui/window.rs`, `src/ui/status_group.rs`,
    `src/ui/run_rail.rs`, `src/ui/screens/changes.rs`, `src/ui/screens/documents.rs`,
    `src/ui/review_modal.rs`, kit bileşenleri gerekirse. **Bağımlılık:** 0.10. **Efor:** M.

- [x] **1.6 — Komut paleti (Ctrl+P) ve bağlamsal eylem paneli** (`command-palette`)
  - **Amaç:** Ctrl+K'yi mevcut bölüm-içi filtre olarak **aynen bırakmak**; ayrı bir
    Ctrl+P kısayoluyla gruplu global palet eklemek (run'lar, repolar, flow'lar, bölümler,
    eylemler); seçili run/flow/dosya için klavyeyle açılan bağlamsal eylem paneli
    (motorun izin verdiği eylemler, yıkıcılar işaretli). "Son görünüm"ü settings'te
    hatırlamak. (UI-06, UI-13, Karar 2)
  - **Kabul:** Ctrl+K'nın davranışı ve etiketi değişmez; Ctrl+P her bölümden
    run/repo/flow/bölüm/eylem açar; klavye ve fare aynı sonucu verir; son görünüm
    doğrulanmış fallback'le açılır.
  - **Dosyalar:** `src/ui/window.rs`, `src/ui/chrome.rs`, yeni palet/eylem paneli modülü,
    `src/store.rs` (last view), probe'lar. **Bağımlılık:** 1.5, 0.8. **Efor:** M/L.

- [x] **1.7 — Attention First board filtresi (varsayılan)** (`attention-first-board`)
  - **Amaç:** Board'un varsayılan görünümünü yeni **Attention First** filtresi yapmak
    (Karar 3): Waiting on you + Blocked koşuları ilk ekranda öne gelir; `All runs` tek
    adımda mevcut yedi-lane/workflow sırasını geri getirir. Lane index'i yapışkan ve
    klavyeyle gezilebilir yapmak; 940/1500 px'te attention koşularını görünür kılmak.
    (L-05, UI-07)
  - **Kabul:** Board ilk açıldığında filtre `Attention First` seçili gelir (yeni
    `RunFilter::AttentionFirst` veya aynı davranışı veren görünüm durumu); 940 ve 1500
    px'te Waiting/Blocked koşuları ve eylemleri ilk ekranda görünür; `All runs` tam
    yedi-lane görünümünü korur; attention yoksa dürüst boş durum ve `All runs`'a geçiş
    vardır; lane index sonuna kadar klavyeyle erişilebilir; probe'lar.
  - **Dosyalar:** `src/ui/board.rs`, `src/ui/runs.rs`, `src/ui/board_model.rs`,
    `src/ui/window.rs`, probe'lar. **Bağımlılık:** 0.8. **Efor:** M.

- [x] **1.8 — Canlı ilerleme ve bütçe** (`live-progress-budget`)
  - **Amaç:** Uzun oturumlarda "çalışıyor mu, takıldı mı?" belirsizliğini kaldırmak:
    dispatch anında oturum başlangıcı/id kaydı, geçen süre, salt-okunur durum, gerekirse
    "Warp Agent'da aç" bağlantısı; attempt bütçesini Run ekranında göstermek. Yeni
    run'da bütçe seçimi 2026-12-28'de Kalan işler'e ayrıldı. (FL-10, FL-18)
  - **Kabul:** çalışan adımda başlangıç zamanı ve geçen süre gerçek veriden görünür;
    takılmada hangi oturumun açık olduğu ve son gözlenen durum okunur; bütçe ui'da
    görünür; mid-run sohbet/yönlendirme yok.
  - **Dosyalar:** `crates/warp-flow-core/src/harness.rs`,
    `crates/warp-flow-core/src/run/session.rs`, `crates/warp-flow-core/src/door.rs`
    (salt-okunur olay geçişi), `src/ui/run.rs`, `src/ui/actions.rs`, `src/store/scan.rs`,
    probe'lar. **Bağımlılık:** 1.1. **Efor:** M.

### Checkpoint 1 — Kokpit

- [x] Run ledger, review delta/bulgular, tam gate kanıtı ve retry kapsamı gerçek bir
  failed/blocked/held run'da uçtan uca çalışır.
- [x] Klavye turu: fare kullanmadan run aç, incele, gate log'unu aç, onay diyaloğuna
  gir/çık, komut paletiyle bölüm değiştir.
- [x] 940×520 ve 1500×960'da attention lane'leri ilk ekranda erişilebilir.
- [x] Core + app testleri, clippy, fmt yeşil; yeni probe'lar.

> **Uygulama notu — 2026-12-27:** Dalga 1 uygulandı ve doğrulandı. Bilinen küçük kalanlar:
> New run formundan attempt bütçesi değiştirme (Run ekranı bütçeyi gösteriyor; form için
> host/new_run kablolaması kaldı); `Needs you` filtresi geriye uyumluluk için `Attention
> First` yanında duruyor; merge adımının satır-içi gate'leri ve gate timeout'ları için tam
> log artefaktı üretilmiyor; Timeline eski arşiv denemelerinde eksik süreyi `—` gösteriyor;
> Repos sort menüsü ve New run düğmesi Dalga 1 sonunda ayrıca klavyeye kazandırıldı;
> `docs/screenshots/` bu turda yenilenmedi.


### Dalga 2 — Akışı yaz, kur ve güvenle değiştir

- [x] **2.1 — New run 2.0 ve ilk kullanım** (`new-run-onboarding`)
  - **Amaç:** Request'i ilk alana almak; flow/effort'u kompakt bir özet + "Değiştir"
    yapmak; akışsız repoda "örnek flow"u tek tıkla kurmak; "Run'lar nasıl işler?" yardım
    paneli ve boş durum kontrol listesi; opsiyonel başlık/slug alanları. (UI-09, UI-17, FL-17)
  - **Kabul:** yeni kullanıcı README okmadan ilk run'ı başlatabilir; flow/effort
    varsayılanları tek satırda görünür; başlık/slug önerilir ve düzenlenebilir; probe'lar.
  - **Dosyalar:** `src/ui/new_run.rs`, `src/run_create.rs`, `src/ui/repo_flows.rs`,
    yardım yüzeyi, probe'lar. **Bağımlılık:** 0.7. **Efor:** M.

- [x] **2.2 — Ön kontrol, doktor ve flow lint** (`preflight-doctor-lint`)
  - **Amaç:** Read-only bir `preflight/doctor`: flow çözülüyor mu, `main`/mevcut branch,
    dirty tree, `.scratch` ignore, gate PATH/toolchain, kilit/bayat cache, repo busy,
    `REPLACE:` kalmış mı; New run/Start/Resume ve CLI'da aynı sonucu göstermek.
    `validate()`'ı ilk hatada durmak yerine toplanan tanılara çevirmek; `probe`'un
    okuduğu toolchain'den gate komutu önermek. (motor opportunities, FL-08, EN-03)
  - **Kabul:** her başarısızlık nedeni + düzeltme adımı verir; read-only yollar host
    başlatmaz; lint; `.scratch` ignore ve gate PATH gibi sık hatalar yakalanır; testler.
  - **Dosyalar:** `crates/warp-flow-core/src/prepare.rs`,
    `crates/warp-flow-core/src/graph.rs`, `crates/warp-flow-core/src/flows.rs`, yeni
    `doctor`/lint modülü, `src/ui/new_run.rs`, `src/ui/screens/workflow.rs`,
    `src/bin/warp-flow-cli.rs`, probe'lar. **Bağımlılık:** 0.3, 0.9. **Efor:** M.

- [x] **2.3 — Güvenli graph editörü** (`flow-editor-safe`)
  - **Amaç:** Editörü güvenli bir yazma yüzeyi yapmak: son kayda dön/undo, yazarken canlı
    doğrulama + düzeltme ipuçları, `[env]`/`repo_map` satırları, bozuk TOML'u editör
    içinde onarma, revizyon farkı/geri yükleme, pin revizyonu ↔ repo revizyonu bandı
    (FL-16), odak/kenar vurgusu ile graph okunabilirliği. (FL-11, UI-12, araştırma)
  - **Kabul:** yanlış graph Save'te hatayı adımda gösterir; pin'lenmiş run'ın flow'u
    değişmişse "bu run rev N, repo rev M" farkı görünür; yürütmeyi etkileyen alanlar
    ayrı listelenir; son revizyon geri yüklenebilir; read-down semantiği korunur.
  - **Dosyalar:** `src/ui/screens/workflow.rs` + `workflow/*`, `src/ui/graph/*`,
    `crates/warp-flow-core/src/flows.rs`, `crates/warp-flow-core/src/graph.rs`, probe'lar.
    **Bağımlılık:** 0.9. **Efor:** M/L.

- [x] **2.4 — İzolasyon tutarlılığı** (`isolation-coherence`)
  - **Amaç:** Flow-agent policy'sini ve `["*"]` auto-proposal varsayılanını **koruyarak**
    (Karar 4) graph düzenlemesinin policy'yi sessizce atlamasını veya bozmasını
    engellemek: yeni harness adımı eklenince policy'ye katılır/uyarılır ya da Save neden
    gösterilerek engellenir; silinen veya kind'ı değişen adım için açık bir çözüm sunulur;
    makine kurulumu kilitlenir (eşzamanlı install yarışı); fallback uyarısı oturumdan
    önce gösterilir. Policy kaldırılmaz, güvenli varsayılana çekilmez. (FL-06, RSK-07,
    ADR-0030)
  - **Kabul:** policy ve `["*"]` varsayılanı değişmez; yeni harness adımı sessizce tam
    yetkiyle çalışmaz; policy uyuşmazlığı Save'te neden ve çözümle birlikte söylenir;
    paralel install'lar bozulmaz; fallback'e düşen adım öncesi uyarı; probe'lar.
  - **Dosyalar:** `src/ui/screens/workflow/fields.rs`, `src/ui/screens/workflow.rs`,
    `crates/warp-flow-core/src/isolation.rs`, `crates/warp-flow-core/src/isolation/*`,
    `crates/warp-flow-core/src/door.rs`, testler. **Bağımlılık:** 2.3; Karar 4 alındı.
    **Efor:** M/High risk.

- [x] **2.5 — Flow yaşam döngüsü ve debris** (`flow-lifecycle-gc`)
  - **Amaç:** Flow card/editör overflow'undan Rename, Duplicate, Import, Export, Delete
    (onaylı, policy ve pin'lerle uyumlu); `flow gc` / debris görünümü: abandon veya held
    sonrası kalan worktree/branch/cache için listeleme, dry-run ve onaylı temizlik
    (motor-sahipli yollar; force-push yok). (FL-11, FL-13, UI-12)
  - **Kabul:** flow adı/file kimliği policy ile birlikte değişir; eski run pin'leri
    bozulmaz; GC yalnız motorun sahiplendiği debris'ı temizler ve ne sildiğini kaydeder;
    onaysız silme yok; probe'lar.
  - **Dosyalar:** `crates/warp-flow-core/src/flows.rs`, `src/ui/repo_flows.rs`,
    `src/ui/flow_detail.rs`, `src/ui/screens/workflow.rs`,
    `crates/warp-flow-core/src/run/graph.rs` (cleanup), yeni `gc`, testler.
    **Bağımlılık:** 2.3, 2.4. **Efor:** M/L.

### Checkpoint 2 — Akış yazma

- [x] Akışsız repo → Agent olmadan ilk flow → ilk run → ilk merge yolu canlıda tamamlanır.
- [x] Save/dirty/removal/REPLACE/pin/stale farkı ve izolasyon uyuşmazlığı için probe'lar.
- [x] Doctor/lint read-only yolda host başlatmıyor; CLI ve app aynı tanıyı veriyor.

> **Uygulama notu — 2026-12-27:** Dalga 2 uygulandı ve doğrulandı. 2.2'nin UI ayağı
> New run ve Run ekranındaki read-only **Preflight** bandıdır (aynı `doctor` raporu,
> düzeltme ipuçlarıyla; Start/Resume/Retry hata metnine de eklenir). Bilinen küçük
> kalanlar: 2.3 revizyon geçmişi oturum-içi bellekte (önceki oturumun revizyonu için
> git geçmişi kullanılır), Undo tuş-başına adım atar, bozuk dosya onarımı açık Save'de
> `Workflow::write` ile yazar (byte değişmişse reddeder); 2.4'te skill-root swap
> atomiktir ama apply-sırası hataları (izin/`dsh plugin install`) oturum-öncesi
> tahmin edilemez, çalışma anındaki kalıcı fallback bandı yedektir; 2.5'te
> `flow_detail.rs` salt-okunur önizleme olarak kaldı, yaşam döngüsü aksiyonları
> repo flow kartlarında; silme pin kontrolü pin'li workflow adı/policy flow'u ile
> eşleşir, eski pin'ler dokunulmaz; gc issue kapsamı o issue'nun item'ları + prune
> girdileriyle sınırlı, held/unmerged debris seçilebilir ama varsayılan güvenli
> değil, prune seçimi hep-ya-hiç; import policy devralmaz. Doctor'da `.scratch/`
> ignore edilmemiş olması (protokolün standart kurulumu) artık Info nottur; asıl
> uyarı ignore edilmiş `.scratch/` içindir (engine commit'leri boş stage eder).
> Yeni Run'da attempt bütçesi alanı hâlâ yok (Run ekranı gösteriyor); ekran
> görüntüleri yenilenmedi.


### Dalga 3 — Dayanıklılık ve platform (ADR'li)

Bu işler Dalga 0–2 sonrasında ele alındı; 2026-12-28 itibarıyla 3.1–3.4, 3.5a
(typed sorular) ve 3.5b (PR merge modu) tamamlandı. ADR-0031 – ADR-0035 kabul
edildi ve her biri testlerle kapsandı. Aşağıdaki "Uygulama notu" bilinen
sınırları ve küçük kalanları listeler.

- [x] **3.1 — Issue klasörü güven sınırı** (`provenance-trust`): `resolved` yalnız doğrulanmış
  merge commit'le geçerli; cevaplar motorun yazdığı dosya yolu/nonce'a bağlı; pin hash'i
  `run.md`'de; `run.md` replay güveni sıkılaşır. (RSK-01, ADR gerekli; L, yüksek risk.)
- [x] **3.2 — Kurtarılabilir commit noktaları ve eşzamanlılık** (`recovery-concurrency`):
  `flow: issue`/`flow: done` için pending-commit yükümlülüğü ve resume'da tamamlama;
  git/gate timeout'unda process-group öldürme; ortak git-dir kilidi; materializer kilidi;
  restore-last-good'da önce kayıt sonra silme. (EN-05, RSK-03/04/05/08)
- [x] **3.3 — Remediation derinliği** (`remediation-depth`): per-task skip/wontfix ve
  rerun-from-step (ADR-0033; `review::skip_task`/`rerun_from_step`, CLI `skip`/`rerun`,
  `run.md` `step_windows`); ikisi de engine-owned ve kayıtta görünür; başarı gibi
  görünmez.
- [x] **3.4 — Headless parity** (`cli-parity`): CLI'da `new`, flow create/validate,
  pause/resume/abandon, review eylemleri ve `--json`; door'a yalnız gerçekten gereken
  ve passive/aktif ayrımını koruyan fiiller; CI senaryosu.
- [x] **3.5a — Typed question steps** (`flow-language-vnext`): `select`/`multi`/`text`
  soru tipleri (LangGraph/Dify deseni, onaysız devam yok; ADR-0034) — engine, doğrulama
  ve UI kartlarıyla uygulandı.
- [x] **3.5b — Opt-in PR merge modu** (`flow-language-vnext`): network + dosya-dışı
  durum, ADR-0035; `mode = "pr"` (push branch, `gh pr create --head <branch> --base main`
  idempotent, `**PR:**` kaydı, insan merge'ini bekleme, açık Resume'da `gh pr view`
  OPEN/MERGED/CLOSED kontrolü, PR-uyumlu `verify_task_merge`); auto-merge yok, passive
  yollar `gh`/ağ çağırmaz.

> **Uygulama notu — 2026-12-28:** Dalga 3 uygulandı ve doğrulandı. Bilinen sınırlar:
> 3.1 güven sınırı issue klasörünü hâlâ yazılabilir bırakır (doğrulanmış commit + kayıtlı
> soru yolu/nonce + pin hash eşiği yükseltir, kriptografik sınır değildir; dış güven kökü
> ilerideki bir ADR); tek run-düzeyi `waiting_question` paralel per-task sorularda farklı
> adım/görev için en-yeni-dosya kuralına düşer; 3.2'de pin hash'i `run.md` ile birlikte
> sahte bir pin değişikliğini tespit edemez, apply-sırası hataları (izin/`dsh plugin
> install`) oturum öncesi tahmin edilemez ve runtime fallback bandı yedektir; 3.3'te
> `**Skipped:**` işareti diğer tracker alanları gibi güvenilir (motor işareti el yazısından
> kriptografik ayrılamaz), skip/rerun çekirdek aksiyonu kendisi devam ettirmez (Host/CLI
> sürer), eski `status: done` + `pending_commit: done` Host/CLI resume ile düzelir; 3.4'te
> protocol-1 door fiilleri (authoring/review) eklenmedi, CLI motora doğrudan gider; 3.5'te
> PR modu yerel merge'in conflict/gate-repair adımlarını atlar, PR kanıtı `Flow-Branch`
> yerine kayıtlı PR bilgileridir, `gh pr create --fill` kullanır ve uzak branch cleanup'ta
> silinmez. New run formunda attempt bütçesi alanı hâlâ yok; ekran görüntüleri yenilenmedi;
> değişiklikler çalışma ağacında, commit edilmedi.

## Riskler ve önlemler

| Risk | Etki | Önlem |
|---|---|---|
| Merge/push düzeltmeleri eski davranışa göre yazılmış run'ları bozar | Yüksek | Her düzeltme için regresyon probe'u; eski kayıtlar için fallback; force-push yok, mevcut invariant'ları test et; ayrı branch'lerde ve `merge_probe` güncellenerek. |
| Dalga 0'ın kapsamı büyük, yeni özellik isteği gelir | Orta | 0A (motor) ve 0B (UI) paralel, her görev kendi başına teslim edilebilir; Dalga 1 ürün yatırımı checkpoint'ten önce başlamaz. |
| Attention First filtresinin lane davranışı yanlış yorumlanırsa | Orta | Karar 3 (varsayılan `Attention First`, `All runs` tam yedi-lane) 1.7 spec'ine yazılır; kabul probe'ları 940/1500 px'te attention koşularını ve `All runs` dönüşünü kanıtlar. |
| Aynı UI dosyalarına paralel yazım | Orta | `src/ui/window.rs`, `chrome.rs`, `status_group.rs`, `run.rs`, `store/model.rs` için tek yazıcı; engine ve UI ayrı; görevler arasında bağımlılık sırası. |
| Redaksiyon heuristik; sır kaçabilir | Yüksek | Savunma katmanı: gate çıktısında kırpma + redaksiyon + env değeri göndermeme + README uyarısı; testlerdeki sahte sırlarla regresyon; gelecekte incelemeyi sağlayacak güvenli kanıt yolu. |
| Timeline/palet yeni state ekler | Orta | D2: türetilmiş görünüm; yalnız "son görünüm" gibi küçük settings; her yeni kalıcı alan ADR/spec ister. |
| Dış desenler invariant'ları aşındırır (auto-approve, timeout, mid-run chat) | Yüksek | Her görevin kabulü "Korunacaklar" listesine karşı denetlenir; araştırma raporundaki "do not copy" maddeleri spec'e girer. |
| Flow lifecycle/rename pin'leri kırar | Yüksek | Eski run'lar dosya adına değil pin kopyasına okumalı; rename geriye uyum/alias veya pin'lenmiş adla devam; testler. |
| Dalga 3 erken başlar | Orta | 3.x yalnız Dalga 2 sonrası; ADR gerektirenler ayrı spec. |

## Doğrulama komutları

- Core: `cargo test --locked -p warp-flow-core`
- App: `cargo test --locked -p warp-flow`
- Odaklı probe: `cargo test --locked -p warp-flow --test <probe>`
- App clippy: `cargo clippy --locked --all-targets -- -D warnings`
- Core clippy: `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings`
- App fmt: `cargo fmt --all --check`
- Core fmt: `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check`
- Build: `cargo build --locked`

(`cargo` bu kabukta PATH'te değilse `PATH="$HOME/.cargo/bin:$PATH"` öne eklenir.)

## Başarı kriterleri

- **Güven:** P1 motor kusurları kapalı ve her biri için regresyon testi var; hiçbir
  kayıt yanlış "tamam" demiyor; gate log'u/transcript'te test sırları görünmüyor.
- **Netlik:** Bir kişi board, run head, list ve Repos'ta aynı attention sayısını ve aynı
  kelimeleri görüyor; board varsayılan olarak `Attention First` filtresiyle açılıyor;
  940×520'de New run/Refresh/queue erişilebilir; held run'da yalnız Approve result var.
- **Kokpit:** Başarısız/blocked/held bir run'da "ne oldu, neden, ne yapmalıyım?" sorusu
  Timeline + review delta + bulgu rayı + gate kanıtıyla tek ekranda cevaplanıyor; klavye
  ile tüm ana akış tamamlanıyor.
- **İlk kurulum:** Akışsız repo'da Warp Agent olmadan ilk flow oluşturulup ilk run
  başlatılabiliyor; off-main/dirty/flowless/REPLACE/başka run sürüyor durumları
  tıklamadan önce veya erken, anlaşılır bir dille durduruluyor.
- **Yazarlık:** Flow düzenlemek kaybolmuyor; adım silmek graph'ı sessizce bozmuyor;
  policy dışına düşen adım öncesi uyarılıyor; flow'lar yeniden adlandırılıp
  çoğaltılabiliyor; debris temizlenebiliyor.
- **Ölçüm:** Anket/telemetri değil, probe + kısa kullanılabilirlik testi: 5 geliştiriciyle
  (a) dokümansız ilk flow, (b) dirty flow sonrası resume, (c) bulgu bulma, (d) klavye
  turu senaryoları. Amaç: yardım almadan tamamlama ve yanlış "done" görmeme.

## Kararlar (kullanıcı, 2026-12-27)

1. **"Needs you" = Waiting + Blocked, tek sayı.** Board lane adları (Waiting on you,
   Blocked) aynen kalır; başlık çubuğu tek "needs you" sayısı gösterir ve blocked
   ikonunu tekrar etmez. Repo scope sayacı farklı bir ad/birim kullanır ("2 repos with
   work" gibi). (0.8)
2. **Ctrl+K mevcut hâliyle kalır.** Bölüm-içi filtre davranışı değişmez. Global komut
   paleti ayrı ve çakışmayan bir kısayolla (öneri: Ctrl+P) eklenir; Ctrl+K'ya dokunulmaz.
   (1.6)
3. **Board'un varsayılan görünümü "Attention First" filtresidir.** Waiting on you +
   Blocked koşuları ilk ekranda öne gelir; `All runs` tam yedi-lane/workflow sırasını
   geri getirir. Filtrenin kesin lane davranışı 1.7 spec'inde netleşir; varsayılan seçim
   `Attention First`'tır. (1.7)
4. **Flow-agent policy'si korunur.** Mevcut policy, makine onayı ve `["*"]` auto-proposal
   varsayılanı aynen kalır. Policy kaldırılmaz, güvenli varsayılana çekilmez; yalnız
   graph düzenlemesinin policy'yi bozması/sessizce atlaması engellenir. (2.4)

## Alınan kararlar

1. **İlk dilim:** Dalga 0'ın tamamı (motor 0.1–0.5 + arayüz 0.6–0.10) kullanıcı onayıyla
   paralel başlatıldı (2026-12-27).
2. **PR modu / typed sorular:** Kullanıcı kararıyla Dalga 3'e bırakıldı; typed sorular
   ADR-0034 (3.5a) ve PR merge modu ADR-0035 (3.5b) ile tamamlandı.

## Kaynaklar

Denetim raporları: [ui.md](../reports/product-review-2026-12-27/ui.md) ·
[flows.md](../reports/product-review-2026-12-27/flows.md) ·
[engine.md](../reports/product-review-2026-12-27/engine.md) ·
[live-ui.md](../reports/product-review-2026-12-27/live-ui.md) ·
[research.md](../reports/product-review-2026-12-27/research.md)

Dış kaynaklardan seçilmişler (tam kaynakça research.md'de):
[Temporal Web UI](https://docs.temporal.io/web-ui) ·
[Airflow UI](https://airflow.apache.org/docs/apache-airflow/stable/ui.html) ·
[GitHub re-run](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/re-run-workflows-and-jobs) ·
[Devin Review](https://docs.devin.ai/work-with-devin/devin-review) ·
[Codex review](https://help.openai.com/en/articles/20001552-review-pull-requests-with-codex) ·
[Linear Triage](https://linear.app/docs/triage) ·
[Linear Inbox](https://linear.app/docs/inbox) ·
[VS Code notifications](https://code.visualstudio.com/api/ux-guidelines/notifications) ·
[Raycast Action Panel](https://manual.raycast.com/action-panel) ·
[GitLab pipeline editor](https://docs.gitlab.com/ci/pipeline_editor/) ·
[n8n dirty nodes](https://docs.n8n.io/build/understand-workflows/understand-executions/understand-dirty-nodes) ·
[LangGraph interrupts](https://docs.langchain.com/oss/python/langgraph/interrupts) ·
[Dify Human Input](https://docs.dify.ai/en/cloud/use-dify/nodes/human-input) ·
[Claude Code checkpointing](https://code.claude.com/docs/en/checkpointing)
