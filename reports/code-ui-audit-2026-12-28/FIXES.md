# Swarm Düzeltme Raporu — warp-flow denetim bulguları

- **Tarih:** 2026-12-28 / 2026-12-29
- **Başlangıç sürümü:** `df5f122` (HEAD değişmedi; değişiklikler commit'lenmedi, working tree'dedir).
- **Yöntem:** Dosya sahipliği çakışmasız paralel swarm (Dalga 1: 8 çekirdek/uygulama/UI ajanı; ardından boşalan slotlara hattın tıkanmaması için paralel Dalga 2 ajanları, toplam ~20 paralel işçi). Her işçi yalnızca kendine ayrılmış dosyaları düzenledi; derleme/test/clippy/fmt bütünleştirmesi tek elden `lead` tarafından yürütüldü. Ajanlara yalnızca bu dalgalar için `cargo` yasağı kondu ki paylaşılan target kilidi ve yarım kalmış çapraz modül durumları yanlış derleme hatası üretmesin.

## Son doğrulama kapıları (tümü yeşil)

| Komut | Sonuç |
| --- | --- |
| `cargo fmt --all -- --check` | **exit 0** (temiz) |
| `cargo clippy --locked -p warp-flow -p warp-flow-core --all-targets -- -D warnings` | **exit 0** (0 uyarı, tüm hedefler) |
| `cargo test --locked -p warp-flow -p warp-flow-core --no-fail-fast` | **exit 0 — 70 test hedefi, 1912 test geçti, 0 başarısız** |

`Cargo.toml`, `Cargo.lock`, `version.toml` ve mevcut paket bağımlılıkları değiştirilmedi. Yeni harici süreç spawn'ları `hide_console` korumasıyla kuruldu ve iki `spawn_guard_probe` da yeşil geçti.

## Düzeltilen gruplar ve kanıtlanan başlıca düzeltmeler

### 1. Akış motoru (`warp-flow-core`)
- **PR merge modu (`mode = "pr"`, ADR-0035):** Açık `**PR:**` merge'i artık `request_changes` / `restart_from_code` / `restore_last_good` / `skip_task` / `rerun_from_step` verb'lerini reddediyor (`merge_refusal` / ilgili planlar). Resume sırasında dal ucu kayıtlı `pr.head`'den farklıysa push edilip `**PR:**` head'i güncelleniyor (`sync_pr_branch_head`), böylece yeni commit'ler push edilmeden PR/branch temizliği yapılmıyor.
- **Rerun from step:** `step_downstream_closure` artık gerçek transit kapanışı hesaplıyor (`A -> B -> C` zincirinde `C` de açılıyor; `StepWindow` ve replay aynı kümeyi kullanıyor).
- **Geçersiz soru cevabı:** Engine bloklarken bağlı soru dosyasını aynı `nonce` ile `state: open`'a geri çeviriyor (repair metni de artık değiştirilemez pin'i düzenlemeyi söylemiyor, FL-09 kalıntısı düzeltildi). Kullanıcı aynı dosyaya geçerli cevabı yazıp resume ettiğinde cevap tüketiliyor; `02.md` açılmıyor ve summary soruyu açık gösteriyor.
- **Push hatası sonrası `merged` satırı:** `remove_merged_row` artık pencere attempt'i yerine `record_row`'un yazdığı `durable_round` ile eşleştiriyor; Retry sonrası push hatasında hayalet `merged` satırı kalmıyor.
- **`produces` güvenliği:** `Workflow::validate` `run.md` ve `workflow.toml` `produces` yollarını (`./run.md` gibi normalize edilmiş halleri dahil) reddediyor. `run_summary_step` / `refresh_summary` da yazmadan önce engine dosyalarını ve `<issue>/agents/` hedeflerini reddediyor. `prepare_with_flow`, `import_flow` ve `Runner::build` ortak `validate_runtime_readiness` (`REPLACE:` placeholder, `produces-collision`, `gate-timeout-zero`) denetimini uyguluyor. `prepare::missing_skills` ortak fonksiyonu `prepare`, `doctor` ve editör tarafından paylaşılıyor.
- **`[env]` PATH:** Çok dizinli `PATH` `split_paths` ile bileşenlerine ayrılıp miras `PATH`'in önüne ekleniyor; boş bileşenler atlanıyor, `join_paths` hatasında miras `PATH` korunuyor. Windows'ta `PATH` anahtarı büyük/küçük harf duyarsız (RSK-03 kapandı).
- **İzolasyon rollback ve MCP guard:**
  - `materialize::apply_inner` hata durumunda yalnız manifest'i değil OpenCode `.md` (ve agent-dir kopyasını), DSH bundle `package.json`/`cordis.patch.yml`, manifest yedek dosyasını ve skill root'u geri yüklüyor. Geri yükleme başarısız olursa `state.materialized` temizleniyor ki `is_current` yanlışlıkla `true` demesin. Dosya sahipliği reddi artık hiçbir yazma yapmadan önce devreye giriyor.
  - `McpRestoreGuard`: açık `ok:false` reddi temiz sayılıp ek `mcp_set` göndermiyor (mevcut `door_probe` sözleşmesi korundu); transport/timeout gibi durumu belirsiz hatalarda best-effort `mcp_set(true)` rollback'i çalışıyor. `Drop` ölü bağlantıda pasif reconnect deniyor (`ensure_started` çağırmadan), hâlâ başaramazsa stderr uyarısı basıyor.
- **Review aksiyonları / kayıt:** `load_run` config `policy: None` geldiğinde pinli politikayı (`<issue>/agents/<id>.toml`) yükleyip `policy:` ve `policy_hash` bütünlüğünü koruyor. `action_runner` `require_clean = false` (yalnız `.scratch` yazan review aksiyonları kullanıcı kirini engellemiyor, `main` checkout kuralı korunuyor); dört plan fonksiyonu `is_closed_record` kullanıyor. Repo lock meşguliyeti artık `Failed` yerine `Refused` döndürüyor.
- **Kilit ve liveness:** `RunLock` sahiplik satırına sonda `· issue <canonical-path>` ekleniyor (`acquire` eski imzası korundu; `live_driver_for` başka issue'nun kilidini bu issue'nun bayat `running:` satırına saymıyor, issue bilgisi olmayan eski formatlar muhafazakâr davranıyor). `rerun_merge_refusal` bayat `running:` alanını liveness olmadan reddetmiyor. `status: paused` kayıtları `running:` yerine `paused_at:` yazıyor (resume konumu `restored` alanından gelmeye devam ediyor, taramadaki `Run.step` `paused_at` yedeğini okuyor).
- **Inline / dispatched harness eşitliği:** Inline `Err` oturum kaydı `sessions/` ve evidence'a yazılıyor. Inline session `Blocked` ayrı `Attempt::Blocked` olarak ele alınıp `when = "blocked"` edge'ini bütçe içinde tetikliyor (transport `Err` tetiklemiyor). Dispatched hatalı ask dosyası artık `Retry::Never` yerine bütçe içinde deneniyor ve kanıt `done` bırakmıyor. `adopt_question` önce `task` alanını sayısal (`u32`) ve diğer alanları doğrulayıp sonra nonce yazıyor.
- **Non-ancestor edge yarışı:** Aynı dispatch batch'inden önce başlayan bir job'ın edge'den sonraki `done` raporu artık span'i tekrar tamamlanmış saymıyor (denetim için `"stale"` satırı yazılıyor, memory ve replay aynı sonucu üretiyor).
- **Özet ve kanıtlar:** Squash `task_diff` artık branch ref'i veya `Flow-Tip` nesne varlığına bağımlı olmadan `<ilk-parent>..<merged>` ağaç farkını kullanıyor — branch'ler silinip GC yapılsa bile `summary` "Files changed" aynı. `Reviews` ön ek tahmini yerine pinli akışın `produces` canonical yollarını okuyor. `## Attempts` yalnız gerçek attempt'leri sayıyor (`skipped`/`waiting`/`held`/`sent-back` hariç). Soru `waiting` kanıtı `attempts/` arşivini şişirmiyor (`-a1` tek arşiv, `run.md` ile tutarlı). Repair başlığı `round` / `round_of` aynı ölçekte (`edge` round'u ve bütçesi). Step id'de `-task-` yasaklandı (dosya adı çakışması önledi). `worktree::lookup` yabancı `.worktrees/` dışı worktree'leri sahiplenmiyor. `diff` git çağrıları `-c core.quotePath=false` kullanıyor (Türkçe dosya adları artık unquoted).

### 2. Host, protocol-1 door, run yaşam döngüsü (`src/`)
- **`Host::answer` / `answer_question`:** Yalnız `state: open` (veya legacy alan yok) soru dosyasını yazıyor; `consumed`/`answered` soruları yeniden yazmıyor, 4.000 karakter üstü cevapları reddediyor ve kendisi `Phase::Waiting` değilken canlı `run_driver` kilidini ön-kontrol ediyor.
- **`Door::close()` ve kaynak sınırları:** Tüm aktif soketler izleniyor; `close()` soketlere `shutdown(Both)` gönderiyor, post-close verb isteklerini hem `handle_request` hem `serve` reddediyor. Push kuyruğu `sync_channel(64)` + `try_send` ile sınırlı — dolu kuyrukta yavaş abone düşürülüyor, `write_timeout` (30 sn) ayarlı. (Aynı anda `Host` üzerinde de `shutting_down` bayrağı yeni worker/answer isteklerini reddediyor ve `Phase::Finishing` slotları meşgul sayılıyor.)
- **Waiting'de Pause:** `Phase::Waiting` iken Pause artık bellekte sahte `Paused` bırakmıyor: `run.md`'ye dayanıklı `status: paused` yazıyor, control sinyalini temizliyor ve `Phase::Paused` yapıyor — mevcut `host_probe` ve `actions_probe` sözleşmeleriyle birebir uyumlu, Resume sonrası çalışıyor.
- **Host worker dayanıklılığı:** Hem run worker hem review worker `catch_unwind` korumalı — panic olursa faz `Running`/`Starting` takılmıyor, `Failed` + `finish()` yazılıyor. `review_action` artık `self.runs` mutex'ini `recv` sırasında tutmuyor ve `recv_timeout(120s)` kullanıyor. `review_worker` `action.apply` hatasında `fail_run` ile `run.md`'yi bozmuyor. `begin` ve harici `abandon` başlamadan önce `run_driver` canlı lock'unu senkron kontrol edip reddediyor (door artık erken `ok: true` demiyor).
- **Run create / delete / archive / author:**
  - `RunDelete` silme anında canlı `run_driver` ve taze `run.md` `status: abandoned` kontrolü yapıyor; `set_archived` da yazma anında `running`/`closing` ve canlı lock reddediyor (restore her zaman serbest).
  - İki yerdeki `write_atomic_bytes` de benzersiz `.{name}.tmp.{pid}.{counter}` + `create_new` temp dosyaları kullanıyor — `.a.tmp-warp-flow` + `a` attachment çakışması düzeldi (iki attachment da korunuyor, regresyon testi var).
  - `validate_attachment_names` kontrol karakterlerini reddediyor ve birleştirilmiş tüm attachment'lara uygulanıyor. Markdown link etiketindeki `[`/`]` escape'leniyor; source-only başlıklar tek satıra katlanıyor. Slug tahsisi atomik `create_dir` `AlreadyExists` döngüsüyle yapılıyor (typed slug `-2` sözleşmesi korundu); klasöre `spec.md` önce, pin `workflow.toml` en son yazılıyor.
  - `git_ignored_paths` stdin yazımını ayrı scoped thread'de yapıyor (20.000 adaylı pipe testi deadlock olmadan geçti).
  - `AuthorHost` `Drop` içinde bounded/idempotent `shutdown_within` çağırıyor; `TMPDIR` hedefin içindeyse overlap kontrolü mkdir'den önce reddediyor.
  - `parse_stamp` yılı `1..=9999` ile sınırlı ve `checked_*` aritmetik kullanıyor (bozuk `started:` yılı scan thread'ini panic ile düşürmüyor).

### 3. UI akış, tutarlılık ve editör
- **Flow editörü (`screens/workflow*`):**
  - `set_kind` Harness dışına geçerken `disable_mcp` sıfırlıyor; `carried_field` `"disable_mcp"` tanıyor; `non-harness-field` artık hep `agent` etiketini basmıyor. (Regresyon probe'u `tests/workflow_probe.rs` içinde eklendi.)
  - `repo_map` ve `timeout_secs` bozuk taslakları (`field_issues`) artık Save'i engelliyor (`save()` ortak `extra_graph_findings()` kullanıyor), `"All changes saved"` yerine `"Unsaved changes"` gösteriyor, Discard temizliyor. Timeout `0`/`abc` artık sessizce `None` (900 s) yapmıyor. Değer baseline'a geri yazıldığında `refresh_dirty()` dirty bayrağını temizliyor.
  - **Save engelleyicileri editörde:** `skill-missing` (ortak `missing_skills`) ve bozuk politika (`isolation_problem`) Save'i engelliyor; `isolation_problem` inspector'ında **Remove isolation** kurtarma butonu çalışıyor. **`no-enabled-step` bilinçli olarak Save'i engellemiyor** (`blocking: false` uyarı) — mevcut sözleşme varsayılan iskeleti tüm adımları kapalı kaydedebiliyor; Start/preflight/New run Create enabled-step zorunluluğunu ayrıca denetliyor.
  - Step `Id` değişimi `depends_on` listelerindeki açık girdileri, `edges[].to`, `on_conflict` ve `on_gate_failed` referanslarını tek Undo adımıyla taşıyor. Dangling `depends_on` girdileri kaldırılabilir kırmızı chip olarak çiziliyor. **All above** chip tooltip'leri gerçek davranışı anlatıyor.
  - `per_task` switch'i eklendi (`flow-step-per-task` / `switch-Per task`, Merge'de sabit, Summary/Cleanup'ta gizli). `add_isolation` / `apply_isolation_proposal` artık Save tamamlanmadan `self.graph`'ı mutasyona uğratmıyor ve hata durumunda `dirty=false` bırakmıyor. Install bildirimi yalnız aynı flow ekrandayken yazılıyor ve poll izolasyon durumunu tazeliyor. `flow_facts` `ask`/`options` (Question bölümü), koşullu `Disable MCP` ve `Windows command` satırlarını gösteriyor. Ekrandaki kalan `workflow`/“This run” metinleri düzeltildi.
- **Soru / Triage / Documents:**
  - `approve_helper` artık plan reddetme uyarısını tam metin yazılırken göstermeye devam ediyor (yalnız `yes` seçiliyken gizliyor).
  - UI `text` cevaplarında 4.000 karakter sınırını hem `answer_enabled` hem submit yolunda denetliyor ve sabit açıklama satırı gösteriyor.
  - Triage guard hedef eylemi (`CloseScreen`, `CloseDetail`, `GoBack`, `SwitchRun`, `DiscardOnly`) hatırlıyor; başarılı Save veya Discard sonrası istenen geçişi yürütüyor, Cancel iptal ediyor. Onay diyaloğu pencere kök overlay'inde (tüm pencereyi örten ve kaymayan scrim), odak alan ve odak iadesi yapan modal; düğmeler `review_button_action` ile klavyeli ve tek dolgulu primary (Save) var. `run.rs` ve `window.rs` çağrı noktalarının tümü doğru `TriagePendingAction` ile bağlandı.
  - Documents `adopt` aynı belge/taslak için `LiveEditorState`'i yok etmiyor (imleç/odak/undo korunuyor); `saving` token kilidi eşzamanlı Save'leri engelliyor; `"Saved HH:MM"` artık yerel saat (`local_clock`).
  - `LiveEditor` üzerindeki yasaklı `text_menu::attach` sarmaları kaldırıldı.
  - Soru kartındaki iki kopya brief düğmesinden tek eylem (`flow-question-brief` / **Open brief**) bırakıldı.
- **New run / preflight / seçimler:**
  - `open_new_run` artık bölümü `Section::Runs`'a ve `screen`'i form gösterecek duruma getiriyor; palette'den açılış `open_new_run_guarded` (`FlowGuardAction::NewRun`) ile unsaved flow guard'ından da geçiyor.
  - New run branch satırı gerçek daldan besleniyor (sabit `"main"` yok); flow-pin engelleri (`has_enabled_step`, `missing_skills`, `REPLACE:`, `produces` çakışma/timeout) hem flow çağrısında hem Create kapısında birleşik (`NEW_RUN_CREATE_BLOCKING_CODES`); preflight `doctor` hesabı UI thread'i dışına taşındı (`run.rs` Run preflight'i de async önbellekli). Pasif kontroller (`dirty-tree`, `repo-busy`, door erişimi vb.) Create'i yanlışlıkla kilitlemiyor (mevcut `new_run_probe` sözleşmesi korundu).
  - `select.rs` Harness/Model/Effort seçimleri tam klavyeli (Tab ile erişim, Enter/Space/Down açma, Up/Down/Home/End gezinme, Enter/Space seçme, Escape kapatma + odağı tetikleyiciye iade).

### 4. UI kabuk, menüler, klavye ve diff yüzeyi
- **Kabuk / history / kısayollar:** `close_run_screen` artık `close_detail` seam'inden geçiyor (`push_history` + `persist_last_view` tutarlı). `Esc` (yalnız Input/editör odaklı değilken ve overlay açık değilken) Run/Changes/Documents üç sekmesinde de run'ı kapatıyor. Kısayol sheet'i ve kapanışlar `board_focus`'a kör park yapmıyor (`shortcuts_return_focus` ve `focus_detail_target`). `ViewSnapshot` `list_narrow_override` içeriyor. (Fold `push_history` GLOSSARY `history` sözleşmesine uygun olduğu için korundu.)
- **Board / status / repo menüleri:**
  - Board `Show:` filtre menüsü açıkken tüm tuşları yakalıyor; `Enter` artık arkadaki kartı açmıyor, menü kendi seçeneklerini geziyor ve Escape tetikleyiciye döndürüyor.
  - Status popover'ı klavyeyle açılınca odağı listeye taşıyor, cursor vurgusu yalnız liste odaktayken çiziliyor; close butonu explicit `close_focus` tab stop'uyla klavyeli ve kapanışta odağı tetikleyiciye iade ediyor. `group_entry_hue` artık gerçek çizim kodunun da kullandığı tek tablo (probe artık kendini test etmiyor).
  - Repo context menüsü (`Menu`/`Shift+F10`/tıklama) açıkken roving cursor (`Up`/`Down`/`Home`/`End`/`Enter`/`Space`/`Esc`) ile gezilebiliyor ve kapanışta `runs_list_focus` üzerindeki liste odağına dönüyor. Repo scope segmentleri ayrı implicit odağa sahip ve Enter/Space çalışıyor; Sort tetikleyicisi ve menüsü klavyeli.
  - About filtre yalnız listeyi daraltıyor; detail, `Copy version` ve linkler hep aynı seçili üyeyi kullanıyor.
- **Review modal, ölü dallar ve kısayol kutuları:** `confirm_review_modal` tüm verb'leri `background_executor` üzerinde koşturup `request_id` ile yalnız hâlâ açık olan aynı modala sonuç yazıyor; `held_result_eligibility` hem Run düğmelerinden hem palette `ApproveResult` aksiyonundan UI thread'ini bloklamıyor. `review_button` ölü ikiz yardımcısı silindi, `review_button_action` tek klavye-destekli yardımcı. `run_explain` menüsündeki erişilemeyen enabled dalı temizlendi.
- **Changes / diff yüzeyi:**
  - Pencere kökünde `TextSelectionLayer` mount edildi; diff gövdesi `text_menu` Copy menüsüne (`Ctrl C` keycap'i) sahip ve pencere `Ctrl/Cmd+C` handler'ı `TextSelection::selected_text` / `read_only_selection_text` okuyor (Input context'inde değilken). Wrap kapalıyken pinned yatay çubuk(lar) Warp Station kalıbıyla (`ScrollbarMode::Always` + `DiffScrollHandles`) çiziliyor (regresyon probe'u eklendi).
  - `patch_section` git `diff --git` başlıklarını tırnaklı/octal ayrıştırmayla tam yol eşitliğiyle eşliyor (non-ASCII ve `foo` vs `foo.txt` önek hatası giderildi).
  - `ChangesScreen` yalnız gerçekten ilgili anahtar değiştiğinde yeniden yükleniyor; mevcut diff üzerinde arka plan yenilemesi tam-yükleme spinner'ı göstermiyor. `is_held()` predicate'i ve `Done`/`Landed`, `Abandoned`/`Closed` durum sözcükleri hizalandı; açık result gate kopyası run Paused olduğunda dürüstçe Resume sonrasına erteliyor. `ReviewBar.facts` ve hatalı ölü `is_destructive` kaldırıldı. Unified/Split ve Wrap kontrolleri Tab + Enter/Space ve kit segment ölçülerinde.
  - `family_shapes_probe` artık sabit 3 dosya yerine tüm `src/ui/**/*.rs` dosyalarını tarıyor ve yeşil.
- **Klavye aktivasyonu genel:** Rail'deki 13 tab stop'un tamamı, diyagram düğümleri (`Diagram`), `detail.rs` `Back` / sekmeler / copy-id, triage `Open in Documents` ve B/I/Link/H1/H2/List/Code araç düğmeleri Enter/Space ile çalışıyor. Soru seçenek satırları, radio kartlar ve ana düğmeler tek aktivasyon (GPUI KeyDown/KeyUp click çakışması çözüldü).

### 5. Ölü kod, tekrar ve tasarım token'ları
- AUDIT E5'teki 5 genel fonksiyon (`is_destructive`, `selected_example`, `preview_detail`, `index_of`, `node_style` ve Layout `index_of` yöntemi), 20 ölü `_for_probe` metodu ve `History::pop` alias'ı silindi (her biri 0 çağrı grep'iyle doğrulandı). `board_model` bayat modül-geneli `expect(dead_code)` ve yalnız testte yaşayan paralel sarmalayıcıları kaldırıldı; testler artık gerçek `board_lens`'i sınanıyor. `DocumentKind::Workflow` varyantı ve ölü eşleşme kolları kaldırıldı. `read_text` üzerindeki gereksiz `#[allow(dead_code)]` kaldırıldı. Probe-only `flow_compose` önizleme getter'ları `_for_probe` kuralına uyduruldu ve paralel `offer_suggestion_text` kaldırılıp probe gerçek üretim akışına bağlandı.
- **Token'lar ve tipografi:** `DANGER` dolgusunda metin artık `ON_DANGER` (`review_modal`, `repo_flows`, `palette`). Küçük ✓ glifi `accent_ink()` kullanıyor. `helpers.rs` `state_pill` yüksekliği scale ediliyor; `render.rs` `helpers.rs` içindeki kopya `primary_button` sarmalayıcısı kaldırıldı. Flow UI'daki `.line_height(relative(...))` değerlerinin tamamı artık belgelenen `1.3` / `1.45` / `1.6` üçlüsüne uyuyor. Palette keycap'leri `field::kbd`, palette onay düğmeleri kit `control_height()`.
- **Dokümantasyon senkronu:** `GLOSSARY.md` (`pr` modu artık uygulanmış ve açık PR koruması; `paused_at`; triage guard eylemi; Steps / Flow görünüm adı), `README.md` (PR open review reddi, resume branch push senkronu, kilit issue segmenti) ve `AGENTS.md` (yeni paylaşılan doğrulama/kayıt/MCP invariant'ları) güncellendi.

## Bilinçli tasarım / sözleşme tercihleri (bulguyla çelişen probe veya GLOSSARY sözleşmeleri)

Swarm sırasında bazı düşük öncelikli audit notlarının mevcut pinli sözleşmelerle çeliştiği ortaya çıktı; üretim kodunu ve testleri tek bir tutarlı sözleşmeye göre şu şekilde uzlaştırdık:

1. **Overflow disabled nedenleri bar altında:** `changes_probe` (`"out of scope..."` nedenini menü kapalıyken bar altındaki `flow-review-reason-*` listesinden okuyor ve overflow menüsü içinde de test ediyor) bu görünürlüğü pinliyor. Bu nedenle `bar.overflow` zinciri geri bırakıldı; C12'nin yalnız menü satırındaki üçlü tooltip/aria tekrarı sadeleştirildi (`aria_label` artık kısa `"label, unavailable"`, neden tek kez görünür metin olarak çiziliyor). `Review` vs `OpenResult` disabled-gösterme farkı da yine iki ayrı probe sözleşmesiyle sabit olduğu için korundu.
2. **Fold tıklamalarının `push_history` yapması:** GLOSSARY `history` maddesi snapshot'a "per-run selections, rail state, list visibility" öğelerini açıkça dahil ediyor; dolayısıyla fold push davranışı sözleşmeye uygun sayılıp korundu, gerçek eksik olan `list_narrow_override` snapshot'a eklendi.
3. **Editörde `no-enabled-step` Save engeli:** Varsayılan şablonun tüm adımları disabled olarak Save edilmesi `repos_flows_probe` tarafından beklenen meşru akış; bu yüzden editörde bilgilendirme uyarısı olarak bırakıldı, zorunluluk `New run Create` ve Start/`prepare` katmanında tutuldu.
4. **Typed `--slug` çakışması:** CLI ve New run probe'ları (`cli_probe`, `new_run_probe`) tekrar verilen typed slug'un `…-2` suffix almasını bekliyor; bu davranış korunarak yalnızca `fs::create_dir` yarışı atomik hale getirildi.

## Güncellenen probe beklentileri (`tests/`)

Yeni davranışın bilinçli ve doğru olduğu yerlerde (ve yalnız gereken satırlarda) probe beklentileri güncellendi:

- `tests/review_actions_probe.rs` ve `crates/warp-flow-core/tests/review_probe.rs`: `Paused` kaydında `running` yerine `paused_at` kontrolü (`restore_last_good_records_before_it_destroys` child assert'i dahil).
- `crates/warp-flow-core/tests/review_probe.rs`: invalid cevap bloğu sonrası soru dosyası `state: open` beklentisi; canlı lock tutulan `runner`'lar sürülünce düşmesi gereken Eligible kontrollerinden önce `drop(runner)`.
- `crates/warp-flow-core/tests/remediation_probe.rs`: canlı kilit tutulan `running: merge@01` reddi (live-driver `"being driven"` nedeniyle) ve kilit bırakıldıktan sonra bayat `running:` ile `rerun_from_step_eligibility`'nin `Eligible` olması.
- `tests/run_question_probe.rs`: tek brief açıcıya işaret eden selector kontrolleri.
- `tests/changes_probe.rs`: modal onay footer'ı metnine sabit (büyük harf başlangıçlı) `"Nothing is sent until you confirm"` kontrolü (footer artık erişilebilir `Role::Status` etiketi de taşıyor) ve yeni yatay diff çubukları regresyon kontrolleri.
- `tests/flow_detail_probe.rs`: `approve-plan` bölüm listesine `"question"` anahtarı eklendi.
- `tests/shell_nav_probe.rs`: status popover'ı klavyeyle açılınca artık liste odaklı olduğu için close butonu açık focus handle ile Enter testi (odak iadesi aynı invariant).
- `tests/run_probe.rs` ve `tests/run_workspace_probe.rs`: `"Next step"` aria etiketi görünür metinle birebir eşleştirildi (WCAG label-in-name).
- `tests/workflow_probe.rs` ve `tests/family_shapes_probe.rs`: `disable_mcp` tür değişimi regresyonu ve tam `src/ui` taraması eklendi.

## Değişiklik kapsamı

- Değişen dosyalar: yalnız `src/`, `crates/warp-flow-core/src/`, `tests/`, `crates/warp-flow-core/tests/`, `AGENTS.md`, `GLOSSARY.md`, `README.md` (kullanıcının önceden untracked olan `docs/ideas/…` ve `docs/intent/` öğelerine dokunulmadı).
- Commit atılmadı (`version.toml` ve `.githooks/pre-commit` version bump'ı tetiklenmedi). İstenirse değişiklikler incelenip kullanıcının onayıyla commit'lenebilir.
