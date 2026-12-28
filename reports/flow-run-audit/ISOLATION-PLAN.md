# Flow izolasyonu — flow'a ait agent policy'si + makine materyalizasyonu

> **Tarihsel plan (2026-12-28 notu):** Bu belge 2026-12-26'da yazılan
> uygulama planıdır. Plan uygulandı (bkz. §6 ilerleme ve "Sonuç notu"); sürüm
> 0.1.223'ten başlayıp 0.1.245'e ulaştı. §9'daki başlangıç prompt'u artık
> geçersizdir ve yeni bir oturuma verilmemelidir.

**Hedef:** Her flow kendi agent'ına sahip olsun; flow'un harness adımları
`step.agent` ile bu agent'ta çalışsın; agent'ın dış skill kataloğu, web,
subagent, plugin gibi yetenekleri repo'da duran bir policy'den gelsin. Policy
hem OpenCode agent dosyasına hem DSH preset bundle'ına materyalize edilsin.
Kurulum makine başına flow başına bir kez onaylansın; kurulamazsa flow yine
eklensin, adım harness'ın varsayılan agent'ıyla çalışsın ve kalıcı bir uyarı
kalsın.

**Bu dosya yeni bir DeepSeek oturumu içindir.** Workspace varsayımı:
`warp-flow` (`/mnt/disk2/Developments/warp-flow`). Yeni oturum bu
workspace'te açılacak. Başlarken `AGENTS.md`, `../warp-suite/AGENTS.md`, bu
dosya, `docs/ideas/per-flow-agent-isolation.md` ve `git status` okunmalı.

**Önceki taslakla fark:** Eski plan global `warp-flow` agent'ı + adım başına
agent seçimi öneriyordu. Kullanıcı bunun yerine **flow başına bir agent ve
flow'a ait policy** yönünü seçti. Global shared agent kurulmayacak; daha önce
kaldırılan config'ler geri gelmeyecek.

---

## 0. Başlangıç durumu (doğrulanmış)

- warp-flow: `main`, `2392d7d`, sürüm **0.1.223**. Çalışma ağacı temiz; tek
  untracked şey `reports/` (bu plan) ve yeni
  `docs/ideas/per-flow-agent-isolation.md`.
- İzolasyon kodu yok. Var olanlar:
  - `Step.agent: Option<String>` (`crates/warp-flow-core/src/graph.rs`) ve
    flow → harness yolunda `agent` geçiyor: `door.rs` `Choice.agent` /
    `choose` (satır ~791–959), `DoorHarness::choose_harness` (~1372),
    `create`/prompt. Graph doğrulaması `agent`'ı yalnız harness adımlarında
    kılmıyor; editor'da Agent alanı yok; authoring agent listesi bilmiyor;
    door kataloğunda agent listesi yok; `choose` agent'ın harness'ta var
    olduğunu doğrulamıyor.
  - Flow create: `flows::create_flow` (legacy `/flow/workflow.toml` ya da
    named `.flow/<id>.toml`, revision 1). İki yaratma yolu:
    `src/ui/flow_compose.rs::add_flow` (New flow composer → **Add flow**) ve
    workflow editor'ün ilk **Save**'ı (`src/ui/screens/workflow.rs`). Flow
    rename/delete yok. `.flow/` alt dizinleri FlowSet discovery tarafından
    yok sayılıyor (`.flow/agents/` güvenli).
  - Flow editörü catalog alanları: `CatalogField::{Harness, Model, Effort}`,
    `CATALOG_FIELDS`, `select_focus: [FocusHandle; 3]`, `select_of` /
    `pick_select` (`fields.rs`), `settle_catalog_fields` (`helpers.rs`),
    `catalog_row` / `select_panel` (`render.rs`). `read_catalog` her harness
    için `harness metadata` + `models` okuyor; `CatalogEntry` (settings.json
    cache, `~/.warp/flow/settings.json`) yalnız models taşıyor.
  - Authoring: `src/author_host.rs` + `crates/warp-flow-core/src/author.rs`
    (`DraftRequest::catalog`, `compose_prompt`, `accept_draft`), izole geçici
    checkout'ta dış oturum; `ensure_started` yalnız açık **Generate with Warp
    Agent** eyleminde.
  - Run pini: `prepare.rs::pin_workflow` → `<issue>/workflow.toml`
    (`layout::pinned_workflow`); mevcut pin her zaman kazanır.
  - `run.md` yazımı `run/session.rs::write_run` (front matter + `**Record:**`
    notları + log tablosu); replay `run/graph.rs` (~440–470). App modeli
    `src/store/model.rs::Run`, okuma `src/store/scan.rs`, uyarı örnekleri:
    `waiting_for: warp-agent` + `Run.waiting_for_door` + `src/ui/run.rs`
    (~706 `render_warning_focus`) + `src/ui/detail.rs` (~799 state pill).
  - Step evidence: `crates/warp-flow-core/src/evidence.rs::StepEvidence`
    (`step`…`command`, `exit_code`, `session`, `commit`, `output`),
    `run/session.rs::write_evidence` ve `AttemptEvidence`. Session kaydı
    `harness.rs::SessionRecord { harness, session, status, text }`.
- OpenCode 2.6.7 (v2) kurulu; v1 ikilisi kurulu değil. Agent dosyaları
  `~/.config/opencode/agents/` (veya `agent/`) altından bulunuyor; v2
  frontmatter'daki v1 `permission: { skill: { "*": deny } }` biçimini
  normalize ediyor (geçici proje agent dosyasıyla `opencode debug agents`
  üzerinden doğrulandı). V1 de per-agent skill permission'ı destekliyor
  (~1.0.191+), v1 üzerinde ayrıca doğrulanmalı.
- Door agent listesi veriyor (read-only doğrulandı):
  `warp-agent-cli harness call agents --params '{"harness":"opencode-v2"}' --json`
  → build, general, explore, …; `{"harness":"dsh"}` → standard, chat, ptc,
  minimal, cordis. Flow'un door çağrısı:
  `client.request("harness", json!({"method": "agents", "params": {"harness": id}}))`
  → `{"agents":[{"name","mode","hidden"}]}`. **warp-agent değişikliği
  gerekmiyor.** (Bu çağrı warp-agent içinde `ensure_harness` yapar; passive
  "host" kuralı warp-agent sürecini başlatmamakla ilgili, aynı şey bugün
  `models` isteğinde de oluyor.)
- DSH `web` profili (0.3.0-rc.5) kurulu. Profil: `~/.dsh/profiles/web/`
  (`package.json` → `dependencies` + `dsh.profile.bundles` listesi,
  `cordis.patch.yml`, `node_modules`). `dsh plugin --profile web <pnpm-args>`
  argümanları pnpm'e aktarır. `dsh --profile web --dump-config` /
  `--dump-default-config` preset'leri gösteriyor. `preset-standard` plugin
  id'leri: `persona`, `agent-instructions`, `time-context`, `tool-bash`,
  `tool-pwsh`, `tool-fs`, `tool-fs-search`, `tool-jobs`, `tool-schedule`,
  `skill-filesystem`, `tool-skill`, `command-goal`, `tool-goal`, `planning`
  (`plan-mode`), `compaction*`, `tool-result-pruner`, `delegation`,
  `tool-subagent-control`, `tool-subagent`, `tool-subagent-fork`,
  `workflow-ptc`, `tool-workflow`, `tool-ask-user`, `tool-todo`, `tool-web`,
  `tool-cordis`, `present`, `tool-document`, `tool-plugin-manager`,
  `tool-plugin-market`.
  `warp-agent-core/src/harness/dsh.rs::launch_args` şunu çalıştırır:
  `dsh web --no-open --host 127.0.0.1 --port <port>` → profil argümanı yok,
  varsayılan `web` profili. Bu yönetilen `dsh` süreci kullanıcının kendi GUI
  `dsh` sürecinden ayrıdır; yine de aynı `web` profilini kullanır.
- Bir agent/preset eklemek `dsh`'ün profil sürecini yeniden başlatmayı
  gerektirebilir. Yönetilen `dsh`'ü yenilemenin yolu warp-agent harness
  `stop`/`start` (ilk istekte tekrar başlar); bu, o sırada warp-agent
  üzerinden koşan DSH oturumlarını keser — aşağıdaki kurallara dikkat.

---

## 1. Kullanıcı kararları (değişmez kabul edilir)

1. **Agent kimliği:** `warp-flow-<repo>-<flow>-<suffix>` (kısa hash soneki).
2. **Policy dosyası:** `.flow/agents/<id>.toml`, flow ile birlikte repo'da ve
   commit'lenir.
3. **DSH:** flow başına **ayrı bundle** (tek yönetilen bundle içinde birden çok
   preset değil).
4. **Başka makinede açılan mevcut flow:** izolasyon kurulumu için **bir kez**
   onay istenir (flow başına, makine başına). Onay hatırlanır.
5. **İzolasyonu düzenleme:** mevcut authoring/draft oturumunu değil, **yeni bir
   isolation chat oturumu** kullanır.
6. **Run-time uyarısının kalıcı yeri:** asistan karar verir. Bu planda:
   `run.md` front matter `agent_fallback`, step evidence alanları, app'te run
   uyarı bandı + adım işareti, flow'da kurulu değil uyarısı + makine durum
   dosyası (aşağıda §4).
7. **"Ekle/çıkar"** üçünü birlikte kapsar: yetenekler, skill allowlist'i, adım
   atamaları.
8. **Mevcut flow'lar:** evet, sonradan bir **Add isolation** eylemi/opt-in akışı
   olacak.
9. **Policy flow revizyonuyla birlikte** saklanır/güncellenir (ikisi aynı
   düzenlemede revision artırır).

Önceki turlarda netleşenler:

- Her yeni flow için izolasyon **otomatik hazırlanır**; kullanıcı otomatik
  öneriyi chat'ten düzenleyebilir; **son bir onay** vardır.
- Kurulum her makinede gerekir. Kurulum başarısız olsa bile **flow eklenir** ve
  uyarı gösterilir (fail-closed değil).
- Run-time'da agent yoksa **uyarı + harness varsayılanı ile devam**.
- Flow başına **tek agent**.
- Base policy warp-flow'da sürümlenir (`base = "warp-flow@1"`).

Bu planın kararlaştırdığı ek noktalar:

- **Atama tek gerçek:** Policy'deki `steps` listesi ile workflow'daki
  `step.agent = "<id>"` alanları birlikte yazılır; drift validation hatasıdır.
  Run-time `step.agent`'ı okur (mevcut prompt/yol değişmez).
- **Flow agent'ı olmayan elle yazılmış agent fail-closed kalır:** Policy'ye ait
  olmayan bir agent adı harness'ın listesinde yoksa adım net bir hatayla
  durur. Uyar + varsayılana düşme yalnız flow'un kendi policy agent'ı içindir.
- **Onay bir kez, red de hatırlanır:** reddedilen flow için bir daha sorulmaz;
  kurulum sonradan yalnız açık bir **Install / Add isolation** eyleminden
  yapılabilir.
- **Policy değişikliği:** repo'daki policy değişince (git'ten gelen onaylı
  düzenleme) kurulum otomatik tazelenir; onay yeniden istenmez.
- **Agent listeleri settings.json cache'ine yazılmaz.** Kurulum anında değişen
  bir listeyi bayat cache'ten göstermemek için editör/run kataloğu canlı okur
  (mevcut `CatalogEntry` yalnız harness/model tutmaya devam eder).
- **Kaldırma:** Policy silinince veya **Remove isolation** ile yerel kurulum
  kaldırılır; git'ten policy kaybolması sessiz otomatik uninstall yapmaz,
  settings'te "orphaned installed agents" listesinde kaldırılabilir olarak
  görünür.

### 1.1 Kullanıcı yanıtları (2026-12-26, netleşti)

- **Yetenek listesi:** listedeki altı yetenek (`web`, `subagents`, `workflow`,
  `plan_mode`, `plugins`, `present`) + `skills` allowlist'i. Başka yetenek
  eklenmeyecek (ör. goals/ask_user/cordis seçilebilir olmayacak).
- **DSH yükseltmesi:** **elle tazele**. DSH sürümü değişince kurulu agent eski
  base listesiyle çalışmaya devam eder; flow detayı "outdated" işaretler ve
  **Install** tazeler. Otomatik yeniden materyalizasyon yok.
- **Silinen policy:** yerel kurulum orphan olarak settings'te kalır, elle
  kaldırılır; sessiz uninstall yok.
- **Isolation chat harness/model:** authoring draft'ının kullandığı **katalog
  varsayılanı**.
- **`docs/flow-example`:** agent alanı yalnız yorum/örnek; generic iskelet
  agent'sız makinelerde de geçerli kalır.
- **`warp-notes`:** kendi flow'una izolasyon bu iş kapsamında, warp-flow
  uygulaması bittikten sonra eklenir (ayrı repo; gerçek kurulum global config
  onayına tabidir).

Ürün sorusu kalmadı; uygulama sırasında doğrulanacak teknik maddeler §8'de.

---

## 2. Policy ve kimlik

### 2.1 Dosya

`.flow/agents/<agent-id>.toml`:

```toml
schema = 1
agent = "warp-flow-warp-notes-example-7f3a"
flow = "example"          # named flow id; legacy slot için "workflow"
revision = 3              # flow'un revision'ı ile birlikte artırılır
base = "warp-flow@1"      # varsayılanların geldiği taban policy sürümü
steps = ["analyze", "code", "review", "fix-gates", "resolve-conflict"]
skills = []               # dış skill allowlist'i; boş = hiçbiri

[capabilities]
web = false
subagents = false
workflow = false
plan_mode = false
plugins = false
present = false
```

- Tüm bilinmeyen anahtarlar reddedilir (`deny_unknown_fields`); tüm boolean'lar
  varsayılan **false** (açıkça izin verilmedikçe kapalı). Yetenek listesi MVP
  için yukarıdaki altı tanedir; kullanıcıya uygulamadan önce son kez
  onaylatılacak açık madde.
- "Core" araçlar (shell, fs read/edit/write, jobs, compaction) her zaman
  açıktır: flow adımları çalışmak için bunlara ihtiyaç duyar. `skills`
  allowlist'i dış skill'ler içindir; flow skill'leri prompt'a gömülü gelir.
- `base` bilinen bir sürüm olmalı; `base = "warp-flow@1"` şu anki tek sürüm.
- `steps`: boş olamaz, adlar benzersiz, her adım flow'da var olan bir
  **harness** adımı (enabled şart değil; sonradan açılırsa atama hazır), flow
  bu adımların hepsinde `agent = "<id>"`, başka hiçbir harness adımında bu id
  yok. Aksi halde policy/flow drift hatası.
- `flow`: flow'un kimliğiyle (`Workflow.name`, legacy dahil) aynı olmalı.
- Bir flow için en fazla bir policy; iki policy aynı flow'u sahiplenirse hata.
  Bir agent id yalnız bir flow'a ait olabilir.

### 2.2 Agent id üretimi

- Format: `warp-flow-<repo-slug>-<flow-slug>-<hash6>`; `[a-z0-9-]`, ilk harf
  `a-z`. OpenCode agent adı ve DSH preset id'si aynı string.
- `<repo-slug>` = repo dizin adının küçük harfe çevrilmiş, `[a-z0-9]` dışını `-`
  yapan hali; `<flow-slug>` = flow id'si (legacy ise `workflow`). Uzunluk
  toplamda en fazla 64 karakter olacak şekilde repo/flow slug'ları kısaltılır;
  hash her zaman korunur.
- `<hash6>` = **flow yaratıldığı anda** repo kökünün kanonik yolu + flow
  kimliği üzerinden sabit (FNV-1a 64 bit gibi bağımlılıksız) 6 hex karakter.
  **Bir kez hesaplanır, policy'de saklanır, asla yeniden hesaplanmaz.** Klon
  başka makineye gidince aynı id kullanılır; böylece aynı isimli iki repo
  çakışmaz ve id taşınabilir kalır. İki farklı repo farklı policy'lerle aynı id'yi
  üretirse (kopyalanmış policy) makine durumunda çakışma uyarısı verilir.
- Var olan bir flow'a **Add isolation** eklendiğinde id o an üretilir.
- `step.agent` genel grammar: `[A-Za-z0-9][A-Za-z0-9._-]{0,63}`; policy agent'ı
  yukarıdaki dar grammar'ı kullanır.

### 2.3 Birlikte yazma

- `flows` modülüne iki dosyalık kaydetme yardımcısı: policy + workflow.
  1. flow'un o anki revision'ını ve policy'nin yokluğunu/yeniden yazılabilirliğini
     kontrol et (stale revision reddi mevcut `Workflow::save` kurallarıyla
     uyumlu).
  2. önce policy'yi yaz (yeni revision N), sonra workflow'u N revision'ıyla yaz
     (adımlar `agent = "<id>"`).
  3. ikinci yazım başarısız olursa (stale revision, diske hata) policy'yi eski
     haline döndür / yeni oluşturulduysa sil. Akış yarım kalmasın.
- Policy revision'ı workflow revision'ıyla birlikte artar. Manuel TOML
  düzenlemesi revision'ı kaydırırsa policy revizyonu eski kalabilir: bu bir
  *not* olarak görünür (hata değil), çünkü flow'a başka bir değişiklik insan
  tarafından yapılmış olabilir. Run pininde `policy@revision` kaydedilir.
- `Add isolation`, düzenleme ve `Remove isolation` bu yardımcıyı kullanır.

### 2.4 Discovery ve doğrulama yeri

- `flows.rs`: `.flow/agents/*.toml` taranır; her policy parse + validate edilir;
  `ResolvedFlow` benzeri sonuç policy'yi taşır. Bozuk policy o flow için bir
  *note* üretir; ilgisiz flow'ları bozmaz. Flow set'inde aynı flow'a iki policy
  veya aynı agent id'ye iki flow → o flow'lar için hata/note.
- `graph.rs`: `Step.agent` yalnız `StepKind::Harness` adımında kabul edilir;
  boş/whitespace = unset; `Step.agent` trim edilir; grammar kontrol edilir;
  round-trip testi. Policy bilgisi graph'a girmez (graph flow dosyasının
  kendisinden ibarettir).
- `.flow/agents/` alt dizini FlowSet'in `.flow/*.toml` taramasına takılmaz
  (mevcut davranış; yine de test edilir).

---

## 3. Makine materyalizasyonu

### 3.1 Hedefler ve plan

Tek policy'den iki harness tanımı türetilir. Materyalizasyon bir **plan** üretir
(yazılacak/silinecek dosyalar, manifest farkı) ve **apply** yapar. Plan onay
ekranında insan görür.

**Yerel durum kökü:** `~/.warp/flow/agents/<agent-id>/`

- `state.json`:
  ```json
  {
    "schema": 1,
    "agent": "warp-flow-…",
    "flow": "example",
    "repo": "/abs/repo",
    "approved_at": "2026-12-26T…Z",
    "declined_at": null,
    "policy": {"revision": 3, "hash": "…"},
    "materialized": {
      "policy_hash": "…", "at": "…",
      "opencode": {"path": "…", "harness": "opencode-v2"},
      "dsh": {"bundle": "warp-flow-agent-…", "preset": "…", "dsh_version": "0.3.0-rc.5"}
    },
    "last_error": null
  }
  ```
  `approved_at` doluysa onay var; `declined_at` doluysa bir daha sorulmaz.
  `materialized.policy_hash`, policy'nin kanonik içerik hash'i (yorumlar hariç
  normalize edilmiş TOML ya da bilinen alanların serileştirilmiş hali). Hash
  eşitse kurulum güncel; farklıysa policy değişikliği olarak otomatik
  tazelenir. DSH sürümü farkı bu hash'e girmez; o ayrı bir "outdated" işareti
  olup yalnız **Install** ile tazelenir (aşağıda).
- `opencode/<agent-id>.md` (materialize içeriğin kopyası)
- `dsh/` (bundle kaynağı: `package.json`, `cordis.patch.yml`)

**OpenCode hedefi:** `~/.config/opencode/agents/<agent-id>.md` dosyası
`~/.warp/flow/agents/<id>/opencode/` içindekinin kopyasıdır. İçerik:

```markdown
<!-- warp-flow agent: warp-flow-… rev 3 → policy hash … -->
---
description: warp-flow flow "example" agent; external skills restricted
mode: primary
permission:
  skill:
    "*": deny
    "allowed-skill": allow
  webfetch: deny
  websearch: deny
  task: deny
---
```

- Marker comment, dosyanın bize ait olduğunu kanıtlar; marker'sız aynı adlı bir
  dosya varsa üzerine yazılmaz (hata + plan'da belirtilir; kullanıcı kaldırıp
  tekrar dener).
- V1/V2 için v1-uyumlu frontmatter kullanılır (v2 normalize ediyor). Yetenek
  eşlemesi: `web=false` → `webfetch`/`websearch` deny; `subagents=false` →
  `task` deny; `skills` → `permission.skill` (`"*": deny` + isim başına
  allow). `workflow`, `plan_mode`, `plugins`, `present` için OpenCode karşılığı
  yoksa **uygulanamayan yetenek** olarak policy/kurulum notuna yazılır ve flow
  detayında gösterilir (sessizce yok sayılmaz). Kesin anahtar adları
  implementasyonda v2 ile doğrulanır (açık madde).
- Kurulum sonrası listeleme: `warp-agent-cli harness call agents --harness
  opencode-v2` (veya door) listesinde id görünmeli. Yönetilen opencode-v2
  sunucusu yeni agent'ı sıcak görüyorsa yeniden başlatma gerekmez; görmüyorsa
  **açık kurulum eylemi** kullanıcıyı uyararak yönetilen harness'ı yeniden
  başlatabilir (aktif oturum varsa önce sor). Run-time otomatik tamir **asla**
  aktif oturumu olan bir harness'ı yeniden başlatmaz; yeni agent görünmüyorsa
  uyarı + varsayılan ile devam eder (açık madde: v2 sıcak yükleme davranışı).

**DSH hedefi (flow başına bundle):**

- Bundle dizini (kaynak): `~/.warp/flow/agents/<id>/dsh/`
  - `package.json`:
    ```json
    {
      "name": "warp-flow-agent-<id>",
      "version": "0.1.0",
      "private": true,
      "dsh": { "bundle": { "patch": "./cordis.patch.yml" } }
    }
    ```
    (DSH 0.3'ün kabul ettiği bundle paket alanı; mevcut bir örnek bundle'ın
    `package.json`'ı ile doğrulanır.)
  - `cordis.patch.yml`: `preset-standard`'ın **shipped** (`dsh --profile web
    --dump-default-config`) plugin listesinden türetilmiş, capability'lere göre
    filtrelenmiş bir `preset-<agent-id>` ekler:
    - `id: preset-<agent-id>`, `name: '@deepseek-ai/dsh-agent-preset'`,
      `config: { id: <agent-id>, name: <agent-id>, description: …, order: 90,
      plugins: [ … ] }`.
    - `skills` boşsa `skill-filesystem` ve `tool-skill` çıkarılır.
      `skills` doluysa `skill-filesystem` `includeDefaultRoots: false` +
      `customSkillDirs: [<per-agent symlink dir>]` ile yalnız izinli skill'leri
      görecek şekilde bağlanır; tool-skill kalır. Symlink dizini
      `~/.warp/flow/agents/<id>/skills/` altında, allowlist'teki skill
      paketlerinin standart köklerden bulunan gerçek dizinlerine işaret eder.
    - `web=false` → `tool-web` çıkar. `subagents=false` → `delegation`,
      `tool-subagent-control`, `tool-subagent`, `tool-subagent-fork` çıkar.
      `workflow=false` → `workflow-ptc`, `tool-workflow` çıkar.
      `plan_mode=false` → `planning`/`plan-mode` çıkar. `plugins=false` →
      `tool-plugin-manager`, `tool-plugin-market` çıkar. `present=false` →
      `present`, `tool-document` çıkar. `command-goal`/`tool-goal`,
      `tool-cordis` gibi diğerleri varsayılan kapalı listede yer alır; base
      listeyle karşılaştırma testi yapılır.
    - Plugin id'leri DSH sürümüne göre değişebilir: bundle üretilirken DSH
      sürümü ve kullanılan base plugin listesinin hash'i state'e yazılır.
      DSH yükseltmesi otomatik yeniden materyalizasyon **tetiklemez** (karar:
      elle tazele): `state.materialized.dsh.dsh_version` bugünkü sürümden
      farklıysa flow detayı "outdated (DSH …)" gösterir ve **Install** yeniden
      materyalize eder; kurulu preset eski listeyle çalışmaya devam eder.
      (Sürüm farkı testi: state eski sürüm gösterirken plan "outdated" der,
      Install sonrası base listesi tazelenir.)
  - Profil kurulumu: `~/.dsh/profiles/web/package.json` yedeği alınır; package
    `dependencies`'e `"warp-flow-agent-<id>": "link:<bundle-dir>"` eklenir;
    `dsh.profile.bundles` listesine paket adı eklenir; `dsh plugin --profile
    web install` (pnpm) çalıştırılır. Bu global profili değiştirir → **onay
    kapısı ve açık bilgilendirme** (bkz. §7). Kaldırmada paket ve bundle
    girdisi çıkarılır, `dsh plugin --profile web install` tekrar çalıştırılır;
    kullanıcının kendi eklediği paketlere dokunulmaz.
  - Doğrulama: `dsh --profile web --dump-config` çıktısında
    `preset-<id>` var mı; `warp-agent-cli harness call agents --harness dsh`
    listesinde `<id>` var mı. Yönetilen `dsh` yeni bundle'ı ancak yeniden
    başlayınca görür: açık kurulum eyleminde `warp-agent-cli harness stop dsh`
    (gerekirse; aktif DSH oturumu varsa kullanıcıya sor) ve ilk kullanımda
    otomatik start. Run-time otomatik tamir, DSH sürecini yeniden başlatmaz;
    yeni preset görünmüyorsa uyarı + varsayılan.
  - Bundle adı ve preset id'si flow başına tektir; aynı `web` profiline N flow
    = N bundle. Bu kullanıcının kendi DSH oturumlarına sadece listede ek bir
    preset olarak görünür; varsayılan preset değişmez.

### 3.2 Onay ve yaşam döngüsü

- **Bir kez onay:** Onay ekranı şunları listeler: yazılacak OpenCode dosyası,
  DSH bundle dizini, `~/.dsh/profiles/web/package.json` değişikliği (paket +
  bundles), pnpm install, gerekirse yönetilen harness yeniden başlatma ve
  bunun aktif oturumlara etkisi. "Kur" onayı `approved_at` yazar.
- **Yeni flow** (her iki yaratma yolu): isolation aşamasında son onay hem flow +
  policy yazımını hem de kurulum onayını kapsar; ekstra onay ekranı çıkmaz.
- **Başka makinede açılan mevcut flow:** policy repo'dan gelir, yerel durumda
  onay yoktur → ilk kullanımda (flow detayı açıldığında ya da o flow ilk kez
  çalıştırılmak istendiğinde) bir kez onay sorulur. Reddedilirse `declined_at`
  yazılır, bir daha sorulmaz; flow detayında "Install isolation" düğmesi kalır.
- **Kurulum hatası:** flow + policy zaten yazılmıştır; hata `last_error`'a ve
  UI uyarısına yazılır. Run-time bunu tekrar dener (onay varsa) ama başarısızsa
  uyarı + varsayılan.
- **Policy değişikliği:** onaylı flow'da `policy.hash` değişince kurulum bir
  sonraki akış açılışında/run öncesi otomatik tazelenir; onay yeniden
  istenmez. Değişiklik flow detayında `policy rev N` olarak görünür.
- **DSH yükseltmesi:** yalnız işaretlenir, otomatik tazelenmez; **Install**
  tazeler (bkz. §3.1). Policy değişikliği otomatiktir, DSH sürüm değişikliği
  değildir.
- **Remove isolation:** flow + policy'den `steps`/`agent` alanları kaldırılır,
  policy dosyası silinir, revision artırılır; yerel kurulum aynı eylemde
  kaldırılır (marker'lı OpenCode dosyası, DSH package/bundle girdisi, durum
  dizini). Onay ekranı yalnız "ne kaldırılacak"ı gösterir; yeni bir izin
  istemez (bu flow düzenlemesinin kendisi onaydır).
- **Policy git'ten silinip yerel kurulum kalırsa:** sessiz uninstall yok;
  settings'te "Installed flow agents" listesinde orphan olarak görünür ve
  oradan kaldırılabilir.

### 3.3 Yerleştirme (kod)

- `crates/warp-flow-core/src/isolation.rs` (yeni, gerekirse `isolation/` alt
  modülleri):
  - `AgentId`, `Policy`, `Capability` (enum; bilinmeyen anahtar reddi),
    `validate_policy(flow, flow_ref, &policy)`, `Policy::base(flow, agent,
    steps)`, `policy_path`, `agents_dir`, `discover_policies`,
    `save_policy_and_flow` / `remove_policy_and_flow` (iki dosyalık kaydetme +
    rollback + revision bump), `policy_hash`.
  - `materialize` modülü: `MachineEnv { dsh_home, opencode_config_dir,
    warp_flow_home }` (testlerde geçersiz kılınabilir; gerçek değerler
    `$DSH_HOME`/`~/.dsh`, `~/.config/opencode`, `~/.warp/flow`), `InstallPlan`
    (dosya/dizin işlemleri + manifest farkı + gereken harness restart'ı),
    `plan(policy, env)`, `apply(&plan, env)` (idempotent; state yazar),
    `uninstall(agent, env)`, `state(agent, env)`, `approve/decline`,
    OpenCode ve DSH render'ları.
  - `skills`: standart skill köklerinden allowlist çözümü (DSH kökleri
    `skill-filesystem` README'sindeki gibi: proje `.dsh/skills`,
    `.agents/skills`, `~/.dsh/skills`, `~/.agents/skills`, bundled; OpenCode
    için proje `.opencode/skills` / kullanıcı kökleri). Bulunamayan isim
    validation hatası.
  - İzolasyon chat prompt'u: `compose_chat_prompt(flow, steps, policy,
    available_skills, catalog)` + öneri dosyası okuma/doğrulama. Authoring'deki
    `DraftRequest` desenine benzer; hedef çalışma ağacına yazmaz.
- `crates/warp-flow-core/src/run/...`: `AgentProvisioner` trait'i (`ensure`
  → `Ready | Missing(reason)`) ya da aynı görevi `DoorHarnessFactory`'ye
  enjekte edilen kanca. Gerçek uygulaması `isolation::materialize` + onay
  durumu; varsayılanı `NoProvisioner` (testlerde sahte). App ve CLI gerçek
  olanı bağlar. Core'un UI'a bağımlı olmaması korunur.

---

## 4. Run-time davranışı ve kalıcı uyarı

### 4.1 Çözümleme

1. `prepare`: flow'un policy'si varsa `<issue>/agents/<agent-id>.toml` altına
   pinlenir (`layout::pinned_policy`); pin, workflow piniyle aynı kurala uyar
   (mevcut pin kazanır). `run.md` front matter'ına `policy: <id>@<rev>` yazılır.
2. Adımın `step.agent`'ı pinned policy'nin `agent`'ına eşitse bu bir **flow
   agent'ıdır**. `DoorHarness::choose_harness` canlı agent listesini
   (`harness` method `agents`) okur:
   - listede varsa → o agent ile çalışır.
   - yoksa → policy ve onay yerelde varsa materyalizasyon denenir, liste
     tazelenir; şimdi varsa → o agent ile çalışır (uyarı yok, `agent` evidence'a
     yazılır).
   - hâlâ yoksa → `agent: None` ile (harness varsayılanı) çalışır; `Choice`'a
     `fallback: Some(reason)` eklenir.
3. `step.agent` policy agent'ı değilse (elle yazılmış) → harness'ın canlı
   listesinde aranır; yoksa veya listelenemiyorsa **adım hata verir** (mevcut
   "explicit pick honoured exactly" kuralı; ADR-0017).
4. Prompt/flow yolu değişmez: `step.agent` zaten door `create`'e gidiyor;
   fallback'te etkin agent `None` yapılır. Step'in kendisi workflow'da
   değişmez.

### 4.2 Kalıcı kayıt (karar)

- `run.md` front matter: `agent_fallback: analyze=warp-flow-…, review=warp-flow-…`
  (`<step>=<agent-id>` çiftleri, virgülle; per-task aynı adım tek kez). Runner
  bu listeyi tutar, resume'da replay eder, temizlemez. `store/scan.rs` bunu
  `Run.agent_fallback`'e okur (`src/store/model.rs`).
- `SessionRecord` (harness → scheduler): `agent: Option<String>` (gerçekten
  kullanılan), `agent_requested: Option<String>` (fallback'te istenen),
  `agent_fallback: Option<String>` (neden sözcüğü; ör. `not-installed`).
  `sessions/<step>.md` front matter'ına da yazılır.
- `StepEvidence` (`steps/<step>.md` + `attempts/<step>-aN.md`): `agent`,
  `agent_requested`, `agent_fallback` (isteğe bağlı alanlar; eski dosyalar
  okunur). `AttemptEvidence` yeni alanları taşır; `write_evidence` doldurur.
- App:
  - `Run.agent_fallback` doluysa Run ekranında başlık altında `WARN` tonlu
    uyarı bandı: "N adım harness'ın varsayılan agent'ıyla çalıştı: … (bkz. adım
    kanıtı)". Adım satırında uyarı ikonu; adım kanıtında "Agent: default
    (warp-flow-… kurulu değil)".
  - Flow detayında policy varsa ve yerel durum `materialized`/`approved`
    değilse uyarı + **Install isolation** düğmesi; `last_error` görünür.
  - `declined` ise flow detayında "not installed (declined)" notu.
- Yerel `state.json` akış uyarısını run başlamadan göstermeyi sağlar; run
  geçmişi değildir.

### 4.3 Kayıt yeri olmayanlar

- `**Record:**` notu eklenmez (prose'a dayalı uyarı istemiyoruz); summary
  deterministik kalır, summary'ye agent bilgisi eklenmez (isteğe bağlı, MVP
  dışı).

---

## 5. Flow yaratma, düzenleme ve UI

### 5.1 Yeni flow — iki yol

Her iki yolda da flow dosyası henüz yazılmadan önce bir **Isolation aşaması**
çıkar:

1. Policy otomatik önerilir: `base warp-flow@1`, `steps` = flow'un tüm harness
   adımları, `skills = []`, tüm yetenekler false; agent id üretilir.
2. Panel özeti gösterir: agent id, atanan adımlar, skill allowlist, yetenekler,
   kurulacak hedefler (OpenCode dosyası + DSH bundle + web profili notu).
3. **Agent ile düzenle** → isolation chat oturumu (aşağıda §5.3). Kullanıcı
   "review adımını çıkar", "web'i aç", "skill X'e izin ver" gibi isteklerde
   bulunur; her turda policy önerisi doğrulanır ve mevcut öneriyle farkı
   gösterilir.
4. **Onayla ve ekle** → `save_policy_and_flow` (iki dosya, revision 1) →
   `materialize` (onay aynı eylemde verilmiş sayılır). Kurulum başarısızsa
   flow + policy yazılmış kalır; sheet kapanır, flow detayı/sheet sonucu kalıcı
   uyarı gösterir. Kullanıcı "Kurulumu atla" derse flow policy'siz eklenir,
   flow detayında **Add isolation** kalır.
5. Flow'da hiç harness adımı yoksa aşama atlanır, kısa bir not gösterilir.

Yol A: `src/ui/flow_compose.rs` — mevcut `add_flow` (core `create_flow`) çağrısı
aşama onayına bağlanır; yeni policy + agent adımları `create_flow` sonrası
aynı yazma helper'ı ile yazılır ya da doğrudan `save_policy_and_flow` kullanılır
(flow yaratma create-if-absent kuralı korunur; yarış koşulunda policy yazımı
geri alınır).
Yol B: `src/ui/screens/workflow.rs` — editörde **yeni** (dosyası henüz
olmayan) bir flow'un ilk **Save**'ında aynı aşama çıkar. Var olan flow'un
sonraki kayıtları aşamayı tetiklemez; onlar için **Add isolation** vardır.

### 5.2 Var olan flow ve başka makine

- Flow detayında "Isolation" bölümü: agent id, policy revision, atanan adımlar,
  skills, yetenekler, harness başına kurulum durumu, `policy@rev`, **Add
  isolation** (policy yoksa) / **Edit isolation** / **Install** / **Remove**.
- **Add isolation**: aynı aşamayı mevcut adımlarla, "öneri hazır" durumunda
  açar; onay `save_policy_and_flow` ile revision'ı artırır + materyalize eder.
- Başka makinede: policy var, `state.json` yok/onaysız →
  - flow detayı ilk açıldığında onay kartı çıkar (onay ekranı tek seferlik).
  - kullanıcı o akışı ilk kez çalıştırmak istediğinde (Run düğmesi) onay
    henüz verilmediyse aynı kart önce sorulur; verilene kadar run başlamaz mı
    yoksa uyarıyla mı başlar? **Karar:** kullanıcı zaten başlatma eylemindeyse
    onay bir kez sorulur; yanıt gelmeden run başlamaz. Reddedilirse/onaylanmazsa
    run uyarı + varsayılan agent ile başlar (kullanıcı isterse hemen başlatır).
  - headless CLI: onay yoksa sormaz; uyarı + varsayılan ile devam eder (veya
    açık bir `--approve-agent-install` bayrağı; MVP'de hayır). CLI çıktısında
    uyarı görünür.

### 5.3 Isolation chat

- Ayrı bir oturumdur; authoring/draft oturumu veya run oturumu değildir.
- `src/isolation_chat_host.rs` (yeni; planda `isolation_host.rs` olarak
  önerilmişti): `author_host.rs` desenini izler:
  - geçici, hedef dışı draft checkout'u (tracked dosyalar + `.flow/`),
  - hedef ağaç parmak izi önce/sonra; hedefe hiç yazmaz,
  - dış external protocol-4 oturum; `ensure_started` **yalnız** açık chat
    mesajı/oturum açma eyleminde (render/catalog yolu asla),
  - açık chat başına tek oturum: ilk mesaj `harness create`, sonrakiler
    `harness send_prompt`; iptal/kapat interrupt + temizlik; hedef değişirse
    teklif reddedilir.
  - snapshot: aşama (idle/thinking/draft-ready/failed), öneri policy'si,
    fark, hata; UI probe'ları için `IsolationChat` trait + sahte host.
- Oturumun çalışacağı harness/model: authoring'in kullandığı gibi katalog
  varsayılanı (karar); flow'un ilk adımının harness'ına bağlanmaz.
- Prompt: mevcut policy (varsa), flow'un adım listesi + her adımın harness'ı,
  izinli yetenek listesi + anlamları, standart köklerden bulunabilen skill
  adları, hedef dosya yolu (`policy-proposal.toml`) ve "yalnız bu dosyayı yaz"
  talimatı. Akış motoru gibi değil, authoring gibi taslak üretir; policy'yi
  onaylamak/uygulamak Flow UI'ın işidir.
- Chat geçmişi harness oturumunda kalır; Flow teklif diff'ini ve doğrulama
  sonucunu gösterir.

### 5.4 Adım başına Agent seçimi ve katalog (mevcut boşluklar)

Bu iş policy'den bağımsız olarak gereken altyapı:

- `door.rs`: `CatalogAgent { name, mode, hidden }`; `CatalogHarness.agents:
  Vec<CatalogAgent>`; `parse_agents`; `read_catalog_over` her etkin harness
  için `agents`'i best-effort okur (hata = boş liste; host başlatmaz, mevcut
  passive istemci). `CatalogHarness`/fixture testleri.
- `choose`: `Choice.agent_fallback` (yeni); elle seçilen agent doğrulaması +
  flow agent fallback kuralı (§4.1). `choose`'ın policy'ye erişimi: pinned
  policy'den gelen `flow_agent: Option<String>` StepRequest/Choice bağlamıyla
  geçirilir (step.agent'ın policy agent'ıyla eşitliği Runner'da bilinir).
  Alternatif: `AgentProvisioner` kancası DoorHarness'ta; model yukarıda.
- `src/ui/screens/workflow.rs` / `fields.rs` / `helpers.rs` / `render.rs`:
  `CatalogField::Agent` (id `flow-step-agent`, label `Agent`, unset "The
  harness's default"), `CATALOG_FIELDS` 4, `select_focus` 4; `select_of(Agent)`
  harness yoksa not, varsa o harness'ın agent'ları (hidden/filter);
  `pick_select(Agent)` `step.agent` yazar; harness değişince yeni harness bu
  agent'ı yayınlamıyorsa temizle (katalog boşsa dokunma); harness'tan çıkınca
  agent temizle; read-only detayda Agent.
  Policy agent'ı UI'da ayrıca "flow agent (policy)" olarak anlaşılır; kullanıcı
  onu step.agent seçiciden değiştirirse drift validation yakalar (kaydetmede
  hata olarak, ya da policy atamasından çıkararak düzeltme önerisi).
- `src/store.rs` cache'ine agent eklenmez (canlı okunur).
- `author.rs`: compose_prompt kataloğuna agent'lar; `accept_draft` agent'ı
  seçili harness'ın listesine göre doğrular. Agent listesi boşsa adlandırılmış
  agent yazılmaz.
- `src/ui/flow_facts.rs`: harness adımında agent (read-only detay); adım
  kartında `agent` görünür.

### 5.5 Flow detayı / settings

- Flow detayı (isolation bölümü) ve `flow_facts`: agent id, policy revision,
  durum badge'i (installed / installed (outdated policy) / installed (outdated
  DSH version) / not installed / declined / failed), atanan adımlar, skills,
  yetenek özeti, **Install** / **Install isolation** / **Edit isolation** /
  **Remove isolation**.
- Settings'te "Installed flow agents" listesi (yerel durum dizinlerinden):
  agent id, repo/flow, policy rev/hash, harness kurulumları, kaldır.
  Orphan'lar (policy'si kalmamış) buradan kaldırılır. (MVP'de basit liste;
  tercihe bağlı.)

---

## 6. Uygulama sırası ve dosya haritası

Önerilen sıra ve her adımın çıktısı (her adımda ilgili testler koşulur):

**İlerleme (2026-12-26):**

- `Step.agent` doğrulaması ve door'a trim edilmiş ad — `3540a75` (0.1.224).
- Policy modülü ve `.flow/agents/` discovery'si — `7588a11` (0.1.225).
- Policy pin + `run.md` `policy:` — `31e0278` (0.1.226).
- Door agent listesi + seçici doğrulama + authoring — `0892e16` (0.1.227).
- Materyalizasyon (OpenCode + DSH bundle, approval/state, uninstall) — `25aae25` (0.1.228).
- Run-time agent çözümlemesi ve kalıcı `agent_fallback` uyarısı — `2230ca2` (0.1.229).
- Workflow editöründe Agent katalog alanı, read-only gösterim — `2cbc777` (0.1.230).
- AGENTS.md izolasyon sözleşmesi + ADR-0030 yazıldı (`599f874`).
- Policy yardımcıları (`propose_policy`, `assign_flow_agent`,
  `clear_flow_agent`, `remove_policy_and_flow`, eksik dosyaya policy+flow
  yazımı) — `0db8ba3` (0.1.232).
- Flow yaratma otomatik hazırlığı: composer **Add flow** ve editör ilk **Save**
  policy+flow yazar, agent'ı kurar; düzenleyicide Agent isolation bölümü,
  Install/Decline/Add/Remove action'ları, `isolation_install` köprüsü —
  `0db8ba3`.
- Isolation chat: `isolation/chat.rs`, `author::run_external_session`,
  `isolation_chat_host.rs`, **Edit with Agent** paneli + öneri özeti + **Apply
  to flow** (`1ce0cb1`); `ensure_started` invariant testi ve AGENTS güncellemesi
  (`188acb4`).
- Run ekranında kalıcı `agent_fallback` uyarı bandı (`10af194`).
- README, GUIDE, flow-example, ADR-0030/index ve fikir notu güncellendi (`ce34991`).

- Integration (kullanıcı onayıyla): gerçek smoke ajanı
  `warp-flow-repo-smoke-00db30` OpenCode + DSH web profiline kuruldu; OpenCode
  (`opencode v2.6.7`) oturumunda flow ajanı dış skill görmedi (`NONE`) ve
  varsayılan ajan 47 skill (sentinel dahil) gördü; `warp-agent-cli harness call
  agents` hem `opencode-v2` hem `dsh` altında ajanı listeledi; `dsh --profile
  web --dump-config` preset'i derledi. Smoke ajanı sonra makineden kaldırıldı.
  `warp-notes` `implement` flow'una `warp-flow-warp-notes-implement-8c5d7a`
  eklendi (flow rev 9, policy rev 9; `fa0bf05`, sürüm 0.1.79); ajan bu makinede
  kurulu ve `warp-flow-cli run … --dry-run` flow'u çözüyor. Smoke ajanı ve
  `dsh` smoke başlatması temizlendi; yalnız warp-notes ajanı kurulu kaldı.
  Release binary'ler (0.1.238) `~/.local/bin`'e kuruldu. Sonuçlar AGENTS.md,
  ADR-0030 ve fikir notuna işlendi (`f507668`).

- Takip işleri: `materialize::installed_agents` / `orphan_reason`, Settings'te
  **Agents** grubu (kurulu ajanlar + orphan'lar için açık **Remove**;
  `settings-agents-*` / `settings-orphan-*` probe'ları) ve `attach_agents`'in
  boş ajan listesini 3 denemeye kadar yeniden sorması (100 ms arayla). Bozuk
  state atlanır; başarısız istek tekrar edilmez. Commit `02cf04d` (0.1.239).

- Otomatik skill ataması: `Policy.skills = ["*"]` tek wildcard'ı; auto-proposal
  (`propose_policy`) bunu yazar; materializer `available_skills` ile kurulum
  anında çözer (OpenCode'da her skill için allow, DSH'de skill plugin'leri +
  ajan skill kökü). Explicit liste ve `[]` korunur; `*` tek başına olmalı.
  chat prompt/accept, editör isolation bölümü (Skills satırı), composer metni ve
  `policy_change_summary` güncellendi. `warp-notes` policy'si `skills = ["*"]`,
  flow/policy rev 10 yapıldı, ajan bu makinede yeniden kuruldu (44 skill; OpenCode
  allow sayısı 44, DSH skill root 44 link, skill plugin'leri açık); gerçek
  OpenCode oturumu 5 skill adı listeledi; commit `96bd0e2` (warp-notes 0.1.80),
  warp-flow `4df15b4` (0.1.241); release binary'ler yeniden kuruldu.

**Kalan:** yok. Ayrıntılı sıra aşağıda.

### Sonuç notu (2026-12-28)

Plan uygulandı; planın önerdiği adlardan gerçekleşenler:

- `src/isolation_host.rs` önerisi → `src/isolation_install.rs` (onay/kurulum
  köprüsü) ve `src/isolation_chat_host.rs` (ayrı isolation chat oturumu).
- Önerilen `tests/isolation_chat_probe.rs` ve `tests/flow_agent_probe.rs`
  oluşturulmadı; gerçek kapsama `tests/flow_author_probe.rs`,
  `tests/flow_compose_probe.rs`, `tests/workflow_probe.rs` ve
  `isolation.rs`/`materialize.rs` dosyalarındaki inline testlerdedir. Run
  fallback bandı testleri `tests/run_workspace_probe.rs` ve
  `tests/run_record_probe.rs` içindedir.
- `tests/flow_run_probe.rs` hiç var olmadı; bu plandaki "mevcut" atfı
  düzeltildi (aşağıda artık gerçek probe adları yazıyor).

1. **Policy + graph** (`isolation.rs`, `graph.rs`, `flows.rs`, `layout.rs`,
   `prepare.rs`):
   - `Step.agent` doğrulaması (harness-only, grammar, trim) + testler.
   - `Policy` parse/validate/base/hash; discovery; drift validation; iki
     dosyalık kaydetme/kaldırma + rollback + revision bump; `.flow/agents/`
     yok sayma testi.
   - `layout::pinned_policy`, `prepare::pin_workflow` yanında policy pini;
     `run.md` `policy:` alanı; mevcut pin kuralları.
2. **Katalog + adım agent doğrulaması** (`door.rs`, `author.rs`):
   - `CatalogAgent`/`agents` read + parse + fixtures.
   - `choose` agent doğrulaması (manuel fail-closed), `CatalogHarness`
     testleri; authoring prompt + `accept_draft`.
3. **Materyalizasyon** (`isolation/materialize`, `isolation/skills`):
   - Plan/apply/state/approval; geçici `MachineEnv` ile OpenCode dosyası, DSH
     bundle manifest + patch, filtreli plugin listesi, symlink skill root,
     idempotent tekrar, yabancı dosya/çakışma koruması, uninstall, DSH
     sürüm/base hash tazeleme; testler.
   - Not: gerçek `~/.config/opencode` ve `~/.dsh` testlerde kullanılmaz.
4. **Run-time** (`harness.rs` `SessionRecord` alanları, `run/steps.rs`,
   `run/session.rs`, `run/state.rs`, `run/graph.rs`, `evidence.rs`,
   `door.rs` `Choice`/`DoorHarness`, `AgentProvisioner`):
   - Fallback + materyalize-et-tekrar-dene; `agent_fallback` run.md alanı,
     evidence alanları, replay, `Run`/scan parse.
   - Birim testleri: bilinen agent kabul; policy agent'ı yok → provisioner
     Ready ise agent ile; Missing ise varsayılan + uyarı; policy dışı agent
     yok → hata; resume'da uyarı korunur.
5. **UI — adım agent alanı** (`workflow.rs`, `fields.rs`, `helpers.rs`,
   `render.rs`, `flow_facts.rs`, probe'lar): Agent seçici, save/reload,
   harness değişimi, read-only; katalog agent listesi.
6. **UI — isolation aşaması, onay, chat** (`isolation_install.rs`,
   `isolation_chat_host.rs`, `ui/` yeni modül, `flow_compose.rs`,
   `workflow.rs` ilk Save, flow detayı):
   - Aşama + öneri + diff + son onay + "Kurulumu atla" + kurulum hatası
     uyarısı; iki yaratma yolu; **Add isolation**; başka makine onayı; reddin
     hatırlanması; isolation chat (sahte host ile probe); hedef ağaç
     değişmezliği.
   - Run ekranı uyarı bandı + adım işareti; flow detayı kurulum uyarısı.
7. **Dokümantasyon + ADR**:
   - `AGENTS.md`'ye invariantlar: flow'a ait policy, `.flow/agents/<id>.toml`,
     iki dosyalık birlikte yazma + revision, pin, fallback+uyarı kuralı,
     policy dışı agent fail-closed, makine başına bir kez onay, global shared
     agent/preset kurulmadığı, materyalizasyon hedefleri, run-time restart
     yasağı.
   - `README.md` / `GUIDE.md` / `docs/flow-example` (generic iskelette agent
     zorunlu değil; yorum/örnek), `docs/adr/0030-flow-agent-isolation.md`
     (yeni ADR: policy sahipliği, pin, fallback, onay).
   - `docs/ideas/per-flow-agent-isolation.md` kararlarla senkron.
8. **Entegrasyon + smoke** (global config onayından sonra; §7):
   - Gerçek bir flow için materyalize et; `opencode debug agents` / door
     listesinde agent; `dsh --profile web --dump-config` + door listesinde
     preset; gerekiyorsa yönetilen harness yenile.
   - Küçük bir smoke flow (opencode-v2, sonra dsh): adım agent ile koşar;
     dış skill kataloğu/tool'u görünmez, flow skill'i prompt'tan çalışır;
     session/evidence `agent` doğru; bilinmeyen policy dışı agent net hata;
     policy agent'ı kaldırılmış flow'da uyarı + varsayılan.
   - **`warp-notes` flow'una izolasyon ekle** (ayrı repo; kullanıcı bu turda
     istedi): warp-flow'daki **Add isolation** akışını gerçek flow'da kullan;
     DSH/OpenCode materyalizasyonu için §7 onayı gerekir. Eklenen policy +
     `step.agent` değişiklikleri warp-notes'ta commit'lenir.
   - `cargo test --locked -p warp-flow-core`, `cargo test --locked`,
     `cargo fmt --all -- --check`, iki clippy. Commit/bump (pre-commit patch
     bump; sürüm 0.1.224+ olacak), gerekirse release binary
     `cargo build --locked --release --bin warp-flow --bin warp-flow-cli` ve
     `~/.local/bin` kurulumu.

Test dosyaları (öneri):

- Core birim: `crates/warp-flow-core/src/isolation/tests.rs` (policy,
  discovery, save/rollback, hash), `isolation/materialize/tests.rs` (temp
  `MachineEnv`), `door.rs` testleri (`parse_agents`, `choose` agent),
  `graph.rs` testleri, `prepare.rs` pin testleri, `run/.../tests.rs`
  (fallback + evidence + replay), `evidence.rs` alan testleri.
- App probe'ları: `tests/workflow_probe.rs` (Agent alanı), `tests/flow_detail_probe.rs`
  (isolation bölümü), `tests/flow_compose_probe.rs` (aşama/onay/atla/hata),
  `tests/flow_author_probe.rs` (authoring) ve `tests/run_workspace_probe.rs` /
  `tests/run_record_probe.rs` (run uyarı bandı). Önerilen
  `tests/isolation_chat_probe.rs` / `tests/flow_agent_probe.rs` oluşturulmadı;
  isolation chat ve install inline testlerle kapsanır.

---

## 7. Global config onay kapısı (uygulama sırasında)

Kod hiç yazılmasa bile gerçek materyalizasyon ve smoke testi şunlara dokunur:

- `~/.config/opencode/agents/<agent-id>.md` (yeni dosya)
- `~/.dsh/profiles/web/package.json` (`dependencies` + `dsh.profile.bundles`
  değişikliği; önce yedek) ve `~/.dsh/profiles/web/node_modules` (pnpm install)
- `~/.warp/flow/agents/<agent-id>/` (yerel state + bundle kaynağı)
- gerekirse yönetilen `dsh`/`opencode-v2` harness'ının yeniden başlatılması
  (aktif oturumlar konusunda uyarı)

**Dokunmadan önce kullanıcıya hatırlat ve onay al.** Onay isterken daha önce
kaldırılan config'leri listele ve bu işin onları geri getirmediğini söyle:

- `opencode-v2-flow` profili / `FLOW_CONFIG`
- zorunlu salt-okunur `flow-review` agent'ı
- `~/.warp/agent/opencode-v2-flow` dizini
- eski settings satırı

Bu planda **global shared bir `warp-flow` agent'ı veya ortak preset yoktur**;
yalnız flow'a ait, benzersiz id'li tanımlar kurulur. Birim/probe testleri
`MachineEnv`'i geçici dizine yönlendirir; global config'e ihtiyaç duymaz.

---

## 8. Doğrulama maddeleri (ürün sorusu değil; uygulamada kanıtlanacak)

1. **OpenCode sıcak yükleme:** yönetilen opencode-v2 sunucusu yeni agent
   dosyasını yeniden başlamadan görüyor mu? Görüyorsa kurulum sıcak yapılır;
   görmüyorsa açık kurulumda yeniden başlatma (aktif oturum uyarısıyla), run-time
   otomatik tamirde asla yeniden başlatma yok.
2. **OpenCode permission anahtarları:** v1-uyumlu `permission` bloğunda
   `webfetch`, `websearch`, `task` ve isim başına `skill: { "<name>": allow }`
   v2 tarafından tam olarak nasıl normalize ediliyor? Uygulanamayan yetenek
   sessizce yok sayılmaz, flow detayında "not enforceable on opencode-v2"
   olarak görünür.
3. **DSH bundle paket alanı:** `dsh.bundle.patch` / `dsh.bundle` alanlarının
   0.3.0-rc.5'te kabul edilen şekli mevcut bir bundle'ın `package.json`'ıyla
   doğrulanır; `dsh --profile web --dump-config` çıktısında preset görünmesi
   test edilir.
4. **Capability → plugin eşlemesi:** shipped `preset-standard` listesindeki
   plugin id'leri sürüme göre değişebilir; filtre testleri bugünkü listeye
   karşı yazılır ve bilinmeyen eksik/artan id'ler testte raporlanır.

---

## 9. Yeni oturum için başlangıç prompt'u (tarihsel — artık geçersiz)

> **Tarihsel:** Bu prompt planı ilk uygulayacak oturum içindir; plan
> tamamlandı ve §6 "Kalan: yok" diyor. Yeni oturumlar bu prompt'u
> çalıştırmamalıdır.

```
warp-flow workspace'indeyiz (/mnt/disk2/Developments/warp-flow).
docs/ideas/per-flow-agent-isolation.md ve
reports/flow-run-audit/ISOLATION-PLAN.md dosyalarını oku; planı uygula.

Önce AGENTS.md, ../warp-suite/AGENTS.md, git status ve mevcut agent/preset
config'lerini read-only incele. Global config değişikliklerinden
(~/.config/opencode/agents/, ~/.dsh/profiles/web/, gerekirse yönetilen harness
restart) önce bana hatırlat ve onay al; daha önce kaldırılan config'leri
listele ve bu işin onları geri getirmediğini söyle:
opencode-v2-flow profili/FLOW_CONFIG, zorunlu salt-okunur flow-review agent'ı,
~/.warp/agent/opencode-v2-flow dizini, eski settings satırı.

Kod/UI değişikliklerini warp-flow'da yap; warp-agent'ı değiştirme. İşi küçük
commit'lerle ilerlet, her adımda core + app testlerini, fmt ve clippy'yi
çalıştır. Base policy altyapısı ve materyalizasyonu geçici bir MachineEnv ile
test et; gerçek harness smoke'u için onay al. Bitince sürümü bump'la (pre-commit
hook) ve gerekirse release binary'leri ~/.local/bin'e kur. Son adımda
warp-notes flow'una da isolation ekle (kullanıcı bu turda istedi); o repo'ya
yalnız policy + step.agent değişikliği yazılır ve kendi repo'sunda commit'lenir.
```
