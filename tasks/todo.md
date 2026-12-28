# warp-flow — güven, kokpit, akış olgunluğu — görev listesi

Plan: [`plan.md`](plan.md) · Denetimler:
[UI](../reports/product-review-2026-12-27/ui.md) ·
[akış](../reports/product-review-2026-12-27/flows.md) ·
[motor](../reports/product-review-2026-12-27/engine.md) ·
[canlı UI](../reports/product-review-2026-12-27/live-ui.md) ·
[araştırma](../reports/product-review-2026-12-27/research.md)

Durum (2026-12-28): Dalga 0–3 tamamlandı (3.1–3.4, 3.5a typed sorular,
3.5b PR merge modu). 0.10, 1.3 ve 1.8'in kabul kapsamı
gerçekleşen işe göre daraltıldı; kalan işler aşağıda tek "Kalan işler" listesinde.
Önceki tamamlanmış planlar arşivde:
[`archive/runs-redesign-plan.md`](archive/runs-redesign-plan.md),
[`archive/step-evidence-plan.md`](archive/step-evidence-plan.md),
[`archive/repositories-plan.md`](archive/repositories-plan.md),
[`archive/ui-language-plan.md`](archive/ui-language-plan.md).

## Dalga 0 — Önce doğruyu söyle

- [x] 0.1 Merge, push ve iniş kimliği (`engine-merge-truth`) — EN-01, EN-02, RSK-09
- [x] 0.2 Gate kanıt önbelleği (`engine-gate-proof`) — EN-04
- [x] 0.3 Başlama ön kontrolü (`engine-start-preflight`) — EN-03, FL-03
- [x] 0.4 Kayıt tutarlılığı (`engine-record-consistency`) — EN-06, EN-07, RSK-06
- [x] 0.5 Kayıt temizliği ve sırlar (`engine-secret-hygiene`) — RSK-02
- [x] 0.6 Dürüst run durumu (`ui-honest-run-state`) — FL-07, FL-15
- [x] 0.7 İlk flow ve akışsız repo kapısı (`flow-first-onramp`) — FL-01, FL-02, UI-08
- [x] 0.8 Attention dili ve dar pencere (`ui-attention-narrow`) — L-01–L-04, UI-10, UI-16
- [x] 0.9 Güvenli flow düzenleme hızlıları (`flow-edit-guards`) — UI-05, FL-04, FL-05, FL-08
- [x] 0.10 Bildirim, etiket ve doküman dürüstlüğü (`ui-notice-copy`) — UI-04, UI-11, UI-15

### Checkpoint 0A — Motor güveni (0.1–0.5)

- [x] Her EN/RSK için adlandırılmış regresyon probe'u; core test + clippy + fmt yeşil
- [x] Push, branch reuse ve gate-cache senaryoları gerçek git fixture'larıyla geçiyor
- [x] Redaction testlerinde sahte sırlar kayıtta/prompt'ta yok
- [x] Hiçbir invariant gevşetilmedi

### Checkpoint 0B — Dürüst arayüz (0.6–0.10)

- [x] 940×520 ve 1500×960'da temel eylemler erişilebilir; title bar çakışmıyor
- [x] Held / busy / no-flow / dirty / REPLACE vakalarında yanıltıcı eylem veya copy yok
- [x] App + core testleri, clippy, fmt yeşil; canlı kısa tur tamamlandı
- [x] Kararlar 1–4 plana işlendi (kullanıcı, 2026-12-27)

## Dalga 1 — Run'ı anla ve yönet (kokpit)

- [x] 1.1 Run defteri / zaman çizelgesi (`run-ledger`)
- [x] 1.2 Review delta, bulgular ve deneme karşılaştırması (`review-desk-delta`)
- [x] 1.3 Tam gate kanıtı ve kanıt-önce sunum (`gate-evidence-full`)
- [x] 1.4 Yeniden deneme kapsamı ve yönlendirme (`retry-scope`)
- [x] 1.5 Klavyeyle tam kabuk ve listeler (`keyboard-complete`)
- [x] 1.6 Komut paleti (Ctrl+P) ve bağlamsal eylem paneli (`command-palette`)
- [x] 1.7 Attention First board filtresi (varsayılan) (`attention-first-board`)
- [x] 1.8 Canlı ilerleme ve bütçe (`live-progress-budget`)

### Checkpoint 1 — Kokpit

- [x] Failed/blocked/held bir run'da timeline, review delta, bulgular, gate log'u ve
      retry kapsamı uçtan uca çalışıyor
- [x] Fare kullanmadan run aç, incele, gate log'unu aç, onay diyaloğu ve palet turu
- [x] 940×520 ve 1500×960'da attention lane'leri ilk ekranda erişilebilir
- [x] Testler, clippy, fmt yeşil; yeni probe'lar

## Dalga 2 — Akışı yaz, kur ve güvenle değiştir

- [x] 2.1 New run 2.0 ve ilk kullanım (`new-run-onboarding`)
- [x] 2.2 Ön kontrol, doktor ve flow lint (`preflight-doctor-lint`) — `.scratch` ignore
      uyarısı doctor/preflight/CLI yüzeyinde gösteriliyor
- [x] 2.3 Güvenli graph editörü (`flow-editor-safe`)
- [x] 2.4 İzolasyon tutarlılığı (`isolation-coherence`)
- [x] 2.5 Flow yaşam döngüsü ve debris (`flow-lifecycle-gc`)

### Checkpoint 2 — Akış yazma

- [x] Akışsız repo → Agent'sız ilk flow → ilk run → ilk merge canlıda tamamlandı
- [x] Save/dirty/removal/REPLACE/pin/stale farkı ve izolasyon için probe'lar
- [x] Doctor/lint read-only ve CLI/app aynı tanıyı veriyor

## Dalga 3 — Dayanıklılık ve platform (ADR'li)

- [x] 3.1 Issue klasörü güven sınırı (`provenance-trust`)
- [x] 3.2 Kurtarılabilir commit noktaları ve eşzamanlılık (`recovery-concurrency`)
- [x] 3.3 Remediation derinliği — per-task skip + rerun-from-step (`remediation-depth`)
- [x] 3.4 Headless parity — CLI create/flow/lifecycle/review, `--json` (`cli-parity`)
- [x] 3.5a Typed sorular — `select`/`multi`/`text` (`flow-language-vnext`)
- [x] 3.5b PR merge modu (opt-in, ADR-0035; auto-merge yok)

## Kararlar (kullanıcı, 2026-12-27)

- [x] "Needs you" = Waiting + Blocked, tek sayı; repo scope sayacı farklı ad/birim
- [x] Ctrl+K mevcut bölüm-içi filtre olarak kalır; global palet ayrı kısayolla (öneri Ctrl+P)
- [x] Board varsayılanı "Attention First" filtresi; `All runs` tam yedi-lane sırası
- [x] Flow-agent policy'si ve `["*"]` auto-proposal korunur; yalnız tutarsızlık giderilir

## Alınan kararlar

- [x] İlk uygulama dilimi: Dalga 0'ın tamamı, paralel başlatıldı (2026-12-27)
- [x] Typed sorular (3.5a) ve PR merge modu (3.5b) Dalga 3'te uygulandı

## Kalan işler

- [ ] `docs/screenshots/run.png` ve `workflow.png` yenile (0.10, 1.8, 2.x notları)
- [ ] Bildirimler için ayrı "son olaylar" geçmişi paneli (şu an 3 kalıcı kart) (0.10)
- [ ] Merge adımının satır-içi gate'leri ve gate timeout'ları için tam log artefaktı (1.3)
- [ ] New run formunda attempt bütçesi seçimi (Run ekranı bütçeyi gösteriyor) (1.8)
- [ ] `Needs you` filtresinin `Attention First` ile birleştirilip birleştirilmeyeceği ürün kararı (1.7)
- [ ] Flow editörü revizyon geçmişi yalnız oturum-içi; önceki oturumlar için git geçmişi (2.3)
- [ ] Başarılı merge sonrası `flow: done` commit'inin push edilmemesi riskini değerlendir (merge satırı tur kimliği 0.4/3.2 ile durable round oldu)
- [ ] Dalga 3 sınırları: issue klasörü hâlâ yazılabilir (dış güven kökü ileride); paralel per-task soru bağlaması run-düzeyi tek `waiting_question`; PR modu yerel merge'in conflict/gate-repair adımlarını atlar; protocol-1 door authoring/review fiilleri yok

## Doğrulama

- [x] `cargo test --locked -p warp-flow-core`
- [x] `cargo test --locked -p warp-flow`
- [x] `cargo clippy --locked --all-targets -- -D warnings`
- [x] `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings`
- [x] `cargo fmt --all --check`
- [x] `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check`
- [x] `cargo build --locked`
