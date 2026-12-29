# Statik Flow vs. Dinamik Orchestrator/Swarm — Kıyaslama ve Geçiş Değerlendirmesi

_Tarih: 2026-12-28. Niyet kaydı: [`docs/intent/dynamic-orchestrator-swarm.md`](../intent/dynamic-orchestrator-swarm.md). Bu belge uygulama kararı öncesi mimari değerlendirmedir; henüz ADR veya spec değildir._

## Kısa Hüküm

**Mevcut statik akışı terk edip tüm flow'ları dinamik swarm modeline geçirmek: Hayır.**
**Dinamik orchestrator bölgesini mevcut akışın yanına, flow başına opt-in yeni bir step türü olarak eklemek: Evet — ama kademeli olarak.**

Mevcut akış önceden parçalanabilir, dosya sınırları belli işlerde daha ucuz, daha öngörülebilir ve çakışma konusunda daha disiplinli. Önerilen orchestrator modeli ise keşif sırasında iş listesi değişen büyük belirsiz işlerde güçlü. İki model birbirinin rakibi değil, aynı makinede iki farklı yürütme modu olmalı.

## Dış Dünyadan Kanıtlar ve Desenler

1. **Anthropic — Building effective agents (Orchestrator-workers):**
   - Orchestrator-workers deseni özellikle "kaç dosyanın ve hangi şekilde değişeceği görevin içeriğine bağlı olan" kodlama işleri için öneriliyor. Yani desenin kendisi senin ihtiyacınla örtüşüyor.
   - Aynı yazı: işin önceden temiz bölünebildiği yerde prompt chaining / sabit workflow tercih edilmeli; karmaşıklık ancak basit yöntem yetmediğinde eklenmeli.
   - Kaynak: <https://www.anthropic.com/research/building-effective-agents>

2. **Anthropic — Multi-agent research system:**
   - Lead agent planı belleğe/dosya sistemine kaydeder (context window dolmasından korunma), subagent'lara hedef + çıktı formatı + araç sınırı + açık iş paylaşımı verir.
   - Effort ölçekleme kuralları prompt'a açık yazılır: basit iş = 1 ajan, orta iş = 2-4 subagent, karmaşık iş = daha fazlası. Modeller kendi başına ne kadar ajan gerektiğini iyi ayarlayamaz; 50 ajan açma ve aşırı mesajlaşma ilk prototiplerde görülen başarısızlıklardır.
   - Maliyet: ajanlar sohbete göre ~4×, multi-agent sistem ~15× token harcıyor. Kullanımın %80'i token bütçesiyle açıklanıyor — kazanç çoğu zaman "daha çok ajan konuştuğu için" değil "daha çok token harcandığı için" geliyor.
   - Kodlama uyarısı: Anthropic açıkça *"çoğu kodlama görevi araştırmaya göre daha az gerçek paralel parça içerir; ajanlar gerçek zamanlı delegasyon ve koordinasyonda henüz iyi değil"* diyor.
   - Kaynak: <https://www.anthropic.com/research/multi-agent-research-system>

3. **Claude Code Agent Teams (resmi dokümantasyon):**
   - Senin tarif ettiğin mimarinin birebir ticari örneği: Team lead + kendi context window'u olan teammates + shared task list + her ajan için JSON mailbox (`~/.claude/teams/.../inboxes/<name>.json`). Peer-to-peer isimle mesajlaşma ve teammate bitince lead'e otomatik idle bildirimi var.
   - **Bizim kurallarımızla örtüşenler:**
     - Yalnızca lead ajan açabilir; "No nested teams — teammates cannot spawn their own teammates" (bizim "code step ancak orchestrator altında açılır" kuralımızla aynı).
     - Shared task list üzerinden bağımlılık takibi (bizim `issues/*.md` + scheduler).
   - **Uyarıları ve sınırları (deneyim kanıtı):**
     - Hâlâ deneysel (`CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS`); session resume'da in-process teammate'ler duruyor, task durumu güncellenmeyebiliyor, kapanma yavaş.
     - Dosya çakışması maddesi net: *"Two teammates editing the same file leads to overwrites. Break the work so each teammate owns a different set of files."*
     - *"Sequential tasks, same-file edits, or work with many dependencies"* için agent team değil, tek session veya subagent öneriliyor.
     - Ajanlar arası mesajlar güvenlik açısından "güvenilmeyen girdi" sayılıyor; bir ajanın "onaylandı" demesi insan onayı yerine geçmiyor (bizim insan gate korumamızla uyumlu).
   - Kaynak: <https://code.claude.com/docs/en/agent-teams>

4. **Anthropic — Patterns and problems in multiagent systems (Ağustos 2026):**
   - Bağımsız paralel alt problemlerde (ör. farklı dosyalarda zafiyet taraması) sürü iyi çalışıyor. **Birbirine bağımlı kod üreten ajanlarda** (12 saatlik ortak oyun geliştirme simülasyonu) sonuçlar zayıf:
     - Eski modellerde PR merge oranı ajan sayısı 10'dan 80'e çıktıkça sert düşüyor; ajanlar çakışan PR'ları terk ediyor.
     - Yeni modeller bu sorunu "az paylaşarak" çözüyor — yani her ajan kendi dosyasına silo çekiyor. Hem gerçek kod paylaşımı hem yüksek merge oranı ancak en yeni nesil modelde (Sonnet 5) sağlanabiliyor.
   - Ayrıca aynı modelden ajanların aynı hataları/branches adlarını korele şekilde ürettiği ("conformity") ve forum/polling baskısı yarattığı gözleniyor. **Mesajlaşmayı zorunlu/açık uçlu bırakmak yerine olay/bağımlılık tetikli ve sınırlı tutmak gerekiyor.**
   - Kaynak: <https://www.anthropic.com/research/multiagent-systems>

5. **Gas Town / Beads + OpenAI Agents SDK:**
   - Gas Town: Kalıcı iş takibi git-backed Beads ledger'da, worktree'ler "Hooks", merge ayrı bir **Refinery** kuyruğunda (Bors tarzı doğrulama), kapasite `max_polecats` governor ile sınırlı, takılan ajanlar ayrı bir watchdog (Witness/Deacon) ile bulunuyor. Mesajlar harness hook'ları (`mail injection`) ile iletiliyor; hook'u olmayan runtimelarda "prime" + `mail check` ile tur başında enjekte ediliyor.
   - Bizim için ders: **merge kuyruğunu yeniden icat etme** — warp-flow'un mevcut sıralı merge barrier + `resolve-conflict` + `fix-gates` zinciri zaten Refinery rolünü görüyor. Ayrıca canlı steer zorunlu olmayan durumlarda tur başı `mail check` çok daha basit ve dayanıklı bir birincil taşıyıcı olabilir.
   - Kaynaklar: <https://github.com/gastownhall/gastown>, <https://openai.github.io/openai-agents-python/multi_agent/>
   - OpenAI tarafı: LLM tabanlı karar ile kod tabanlı orkestrasyonu karıştırmak resmi öneri; bizim "LLM karar verir / scheduler uygular" kuralımız tam bu hibrit desen.

## Kod Düzeyinde Doğrulanan Gerçekler

Bu maddeler tahmin değil, mevcut checkout'ta okunan koddan çıkan tespitlerdir:

1. **Mevcut akış çakışan task'ları zaten paralelleştirmiyor.**
   - `crates/warp-flow-core/src/run/steps.rs:508-523`: `Files:` listesi örtüşen iki task aynı dalgada başlamaz; spec-kit `[P]` kuralı modelin tercihine değil motora bağlıdır.
   - `crates/warp-flow-core/src/artifact.rs:520,607`: `**Files:**` alanı task dosyasından ayrıştırılır ve `files_overlap` ile karşılaştırılır.
   - Sonuç: "Aynı yeri kodlayan iki ajanın birbirinden habersiz aynı anda yazması" bugün mevcut akışta zaten büyük ölçüde engellenmiş durumda. Önerilen swarm buna rağmen daha iyi değil; bu korumayı kaldırırsak daha kötü olabilir. Swarm prompt'unun da `**Files:**` disiplinini sürdürmesi şart.

2. **Scheduler bugün "wave-synchronous" çalışıyor (canlı swarm için en büyük kod engeli bu).**
   - `crates/warp-flow-core/src/run/steps.rs:735-1029`: `dispatch(jobs)` bir dalgadaki tüm worker thread'leri açıyor ve `while applied < expected` döngüsüyle hepsini toplamadan (`handles.join()` dahil) dönüyor. Döngü sırasında scheduler sadece rapor alıp `refresh_running` yapıyor; yeni iş başlatmıyor veya intent işlemiyor.
   - Dolayısıyla orchestrator'ı ve child'larını mevcut `dispatch` içine sokarsak, orchestrator'ın ortadan yazdığı "yeni step ekle / şunu kaldır" intent'leri **diğer tüm ajanların turu bitirene kadar** (tek tur sessizlik sınırı 900 sn'ye kadar sürebilir) uygulanamaz.
   - Ayrıca her worker kendi `factory.build()` bağlantısını açıyor (`steps.rs:882-883`). Canlı `steer` için scheduler'ın çalışan worker'ın blocking çağrısına dokunmadan ayrı bir kontrol bağlantısı üzerinden `inbox` / `update_inbox` / `interrupt` çağırması gerekir.

3. **Oturum modeli bugün "1 attempt = 1 yeni session, 1 prompt, 1 await_idle".**
   - `crates/warp-flow-core/src/door.rs:1385-1486`: her attempt `harness create` ile yeni session açar, subscription daraltır, `send_prompt` atar, `await_idle` ile ilk idle'a kilitlenir.
   - Peer-to-peer mesajlaşmada A ajanının B'ye yazdığı mesajı B'nin mevcut `await_idle` döngüsüyle ilişkilendirmek gerekir; steer geldiğinde OpenCode idle→running geçişleri yapabilir veya ikinci bir prompt kuyruğa girer. Mevcut `await_idle` bunu yanlış "tur bitti" sinyali sayabilir.

4. **`steer` kapısı OpenCode v2'de var, DSH ve OpenCode v1'de yok.**
   - OpenCode v2: `send_prompt` (`/api/session/{id}/prompt`), `inbox` (`GET /api/session/{id}/inbox`), `update_inbox` (`PATCH .../inbox/{item}` body `{"delivery":"steer"}`) mevcut (`warp-agent-core/src/harness/opencode_v2.rs:744-790, 904-926`).
   - DSH: `inbox`, `update_inbox` ve `cancel_inbox` açıkça `Err(HarnessError::Unsupported(...))` döndürüyor (`dsh.rs:736-750`). Yani sessiz düşme riski yok; kapı hatası olarak fail-closed kuralımız doğal çalışır.
   - **Beklenti sınırı:** `steer`, "çalışan shell komutunu anında öldür" demek değildir. OpenCode v2'de prompt bir inbox öğesidir; steer o öğenin mevcut turda model sınırında ele alınmasını sağlar. Alıcı ajan o sırada 8 dakikalık bir test/build komutunu çalıştırıyorsa, mesaj aracın o anki çağrısı bitene kadar işlenmeyebilir. Bunu kullanıcıya "anında ekrana müdahale" diye değil, "modelin bir sonraki karar adımına müdahale" diye sunmak gerekir.

5. **`effort` (variant) altyapısı zaten hazır — ama task bazında değil step bazında.**
   - `Step.effort` şemada var (`graph.rs:285`) ve door'a `variant` olarak gidiyor. Aynı harness/model içinde oturumun effort'unu değiştirmek OpenCode v2'de mümkün (`apply_prompt_choice` `variant` destekliyor), ancak bugünkü `apply_prompt_choice` `model` olmadan sadece `variant` gelirse erken return yapıyor (`opencode_v2.rs:335-341`); model sabitken sadece effort değiştireceksek bu koşulun da düzeltilmesi gerekir.

6. **Sabit grafik değişikliğinin zincirleme etkileri (merge gate'leri).**
   - `merge` adımı, bağımlılıkları olan gate'leri çalıştırır. Orchestrator tanımlı bir `test`/`lint` gate'ini silerse bağımlılıklar şeffaflık kuralıyla aşağı geçer ve **merge artık o gate olmadan land eder.** Bu onayladığımız serbestlikle tutarlı ama güvenlik/regresyon riskidir. Mutlaka summary ve UI'da görünür (ör. mevcut `agent_fallback` uyarı bandı gibi "orchestrator tarafından kaldırılan gate'ler: lint, test" bandı) ve `approve-result` öncesinde insana gösterilmelidir.

7. **Worktree gerçeği: Mesaj kodu taşımaz.**
   - A ajanı `src/foo.rs`'de fonksiyon imzasını kendi worktree'sinde değiştirdiğinde, B ajanına `steer` ile mesaj gitse bile **B'nin worktree'sindeki `src/foo.rs` eski halindedir** (çünkü A henüz commit etmemiş veya merge olmamış olabilir).
   - Mesaj yalnızca "ben imzayı şuna çeviriyorum" diyen bir *iddiadır*. B'nin buna göre kod yazabilmesi için mesajın yapılandırılmış kontrat içermesi (imza/diff özeti + mümkünse A'nın worktree yolu veya commit referansı; B kendi worktree'sinden A'nın worktree dosyasını salt-okunur açıp bakabilsin) ve merge sırasının buna göre ayarlanması gerekir. Bunu tasarlamazsak "mesajlaşarak uyum sağladılar" hissi yaratılır ama merge'de çakışma devam eder.

## Boyut Bazında Kıyaslama

| Boyut | Mevcut statik flow (`analyze → approve-plan → per_task code → gates → review → merge`) | Önerilen dinamik orchestrator / swarm | Nerede hangisi daha mantıklı |
|---|---|---|---|
| **Önceden bilinen, iyi sınırlanmış iş** | Deterministik DAG, run öncesi pin'lenmiş grafik, düşük token maliyeti, öngörülebilir süre | Gereksiz ek planlayıcı katmanı; orchestrator ve peer mesajları ek tur/token üretir | **Mevcut akış** açık ara önde |
| **Keşifle şekil değiştiren belirsiz iş** (çalışırken yeni alt işler çıkması, bazı task'ların gereksizleşmesi) | Yeni iş ancak `question` ile insana sorularak, blokla/repair ile ya da manuel müdahaleyle girer; mevcut back-edge'ler sınırlı span'i geri oynatır | Orchestrator child task açıp eski task'ı kapatabilir; Anthropic'in kodlama için önerdiği desen tam bu | **Yeni yapı** önde |
| **Dosya/modül çakışması önleme** | `Files:` overlap kontrolü ile paralellik zaten engelleniyor + merge barrier + `resolve-conflict` | Mesajlaşma + steer, ancak peer'ler hâlâ ayrı worktree'de; dış kanıtlar peer koordinasyonunun zor olduğunu gösteriyor | **Mevcut akış** daha güvenli; swarm `Files:` korumasını devralmalı |
| **Effort (`variant`) optimizasyonu** | `step.effort` statik; tüm task'lar aynı effort'u alır | Her child'a işe göre `low`/`medium`/`high`/`max` atanabilir | **Yeni yaklaşım** daha iyi — ama bunun için tüm swarm motorunu yazmak şart değil (Aşama 0) |
| **Ajanlar arası gerçek zamanlı koordinasyon** | Ajanlar birbirini doğrudan tanımaz; iletişim `review.md`, task dosyaları, gate çıktıları ve back-edge bulgularıyla tur sonunda olur | Aynı bölgedeki kontrat değişikliği / keşif bilgisi canlı steer ile paylaşılır | Kritik API/mimari kesişimlerinde **yeni yapı** avantajlı; tekrarlı "ben şuradayım" trafiğinde kötü |
| **Maliyet (token & süre)** | Daha düşük; `max_parallel` ile kapasite kontrollü | Multi-agent için ~4-15× token artışı; orchestrator + N worker + steer turları cache maliyetini de artırır | **Mevcut akış** önde |
| **Resume / denetlenebilirlik** | Çok güçlü: `.scratch` dosyaları, `run.md`, attempt arşivleri, deterministik `summary` | Senin scheduler-only + intent event-log tasarımın sayesinde iyi kurulabilir; Claude Code Agent Teams'ın session-içi takımından daha sağlam olma potansiyeli var | İyi tasarlanırsa **başa baş / yeni yapı**, ama refactor maliyeti yüksek |
| **Implementasyon riski (bu repoda)** | Zaten çalışıyor ve testlerle korunuyor | Wave-senkron `dispatch`, blocking `await_idle` tek-tur modeli, UI grafik/edge doğrulaması, `summary` ve `attempts/` bütünlüğü aynı anda zorlanıyor | **Mevcut akış** çok düşük riskli |

## Önerilen Yol: "Yerine Geçiş" Değil, "Opt-in Bölge + Üç Aşamalı Kanıtlama"

### 1. Genel karar
- Mevcut `kind = "harness"` / `per_task` zinciri **varsayılan ve birincil model olarak kalsın.** `.flow/workflow.toml` formatı ve `analyze → approve-plan → code → ...` akışı kırılmasın.
- Yeni yapı, mevcut `StepKind` ailesine **yeni bir adım türü** (`kind = "orchestrator"`) olarak eklensin. Bu adımın `depends_on` ve downstream ilişkisi normal grafik kurallarına uysun; sadece kendi bölgesi içindeki dinamik child task/step overlay'ini yönetsin.
- Böylece kullanıcı bir flow'da ister sabit `code` step'ini ister orchestrator bölgesini seçer. İkisi aynı şema ailesinde yaşar; eski flow'lar schema/replay kırılmaz.

### 2. Aşama 0 — Swarm'sız kazanım (küçük, hemen geri alınabilir)
- **Task bazında effort:** `analyze` task dosyasına `**Effort:** low|medium|high|max` (isteğe bağlı) yazabilsin; `per_task` `code` step'inin `effort` alanı boşsa task'ın effort'unu kullansın. Bu, isteğinin en net faydasını (doğru işe doğru düşünme bütçesi) motoru dinamikleştirmeden verir.
- Ölçüm: aynı 10-15 görevlik eval setinde sabit `max` vs. task-bazlı effort karşılaştırılır (token, süre, gate geçiş oranı).

### 3. Aşama 1 — Bölge-içi dinamik planlama ve checkpoint'li yeniden örülme (steer'siz)
- Orchestrator kendi bölgesindeki child task'ları yönetir; child'lar mevcut `per_task` worktree/gate/review makinesinde çalışır.
- **Wave-senkron motoru tamamen yıkmak yerine bölge sınırı (barrier) kullanılır:** Orchestrator intent'leri yazar → scheduler bölgeyi açar → child task'lar mevcut dalga mantığıyla koşar → bölge içinde bir orchestrator checkpoint turu (planı gözden geçirip yeni `add_step` / `remove_step` / `effort` intent'leri yazar) → bölge kapanana dek sınırlı sayıda tur.
- Mesajlaşma bu aşamada **tur başı mailbox okuma** ile yapılır (session'lara `harness send_prompt` ile yeni tur açılır; ajanlara "işe başlarken ve önemli bir değişiklik yapmadan önce mailbox dosyasına bak" kuralı verilir). Böylece `await_idle` ve dalga modeli kırılmaz, ama ekleme/kaldırma ve görevler arası bilgi paylaşımı zaten çalışır.
- Intent'ler atomik JSON dosyaları + idempotency key (`intent_id`) ile yazılır; ajan kabuk komutunu tekrar çalıştırsa bile aynı step iki kez açılmaz. Scheduler uygulamadan önce DAG, dokunulmaz adım, effort whitelist ve `max_children` limit kontrolü yapar.

### 4. Aşama 2 — Yalnızca OpenCode v2'de canlı steer pilotu (Aşama 1 yetmezse)
- Aşama 1 metriklerinde "çakışma/uyumsuzluk merge'de veya çok geç ortaya çıkıyor" hipotezi doğrulanırsa, canlı mod için `dispatch` içindeki `recv_timeout(150ms)` döngüsü genişletilerek sürekli çalışan tek-yazar event loop'a geçilir (koşan işler sabit bir dalgada beklenmez, kapasite boşaldıkça intent kuyruğundan yeni iş başlar).
- Scheduler ayrı bir door bağlantısıyla çalışan oturumun `inbox` id'sini bulup `queue → update_inbox(steer)` çağırır. Worker tarafında `await_idle` tur sonu ile steer ara-geçişini ayırt edecek şekilde güncellenir.
- Mesaj payload'ı serbest metin yanında **yapılandırılmış kontrat alanı** (ör. değişen arayüz, ilgili `Files:` yolları, ilgili worktree/commit referansı) taşır.
- DSH için `Unsupported("update_inbox")` zaten kapıdan hata döndüğü için intent kaydı `blocked`/repair olarak fail-closed kapanır; sessiz fallback yapılmaz.

### 5. Aşama 0/1 için sert bütçe ve güvenlik rayları (Anthropic ve Gas Town dersleri)
- `max_children` (bölge başına üst sınır), `max_parallel` (zaten var, aynen bağlanır), toplam child token/turn bütçesi, intent işleme hız sınırı (polling/intent spam'ini önlemek için debounce).
- Orchestrator'a prompt'ta açık effort dağıtım kuralları: küçük/dar kapsamlı iş `low`, orta iş `medium`, kritik mimari/karmaşık hata `high`/`max`. Sürünün kendi kendine 50 alt-ajana büyümesi yasaklanır.
- Dokunulmaz adımlar + `summary`'nin kaldırılan adımları, iptal edilen child task'ları ve kaldırılan gate'leri **ayrı bir bölümde** göstermesi (`summary` deterministik kalır, kayıtlardan okur).
- İnsan onayı sınırı korunur: peer mesajlarından gelen "her şey tamam / onaylandı" iddiaları `approve-plan`/`approve-result` dosyalarına asla yazılmaz.

## Son Cevap

**Bu yeni yapıya komple geçmemeliyiz.** Mevcut akışın disiplini (dosya-odaklı çakışma önleme, pin'li DAG, deterministik gate'ler, sıralı merge barrier ve resume güvenliği) zaten değerli ve üstünde durulacak kadar iyi. Ancak **yeni yapıyı opt-in bir `orchestrator` adımı olarak eklemeye değer** — çünkü başlangıçta parçalanması bilinemeyen büyük işlerde statik plan gerçekten sınırlı kalıyor ve `effort` varyantlarını dinamik atamak ciddi maliyet/kalite kazancı sunuyor. Kademeli yol (Aşama 0 → Aşama 1 → kanıtlanırsa Aşama 2) bizi en riskli iki hamleden (tam dalga modelini en başta yıkmak ve tüm koordinasyonu LLM mesajlaşmasına emanet etmek) korur.
