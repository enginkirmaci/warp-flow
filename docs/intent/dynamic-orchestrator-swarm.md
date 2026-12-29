# Dinamik Orchestrator ve Swarm Akışı — Statement of Intent

_Durum: Kullanıcı tarafından interview-me sürecinde açıkça onaylandı (2026-12-28). Bu belge bir niyet kaydıdır; uygulama spec'i veya ADR değildir._

- **Outcome (Amaç):** `analyze` → `approve-plan` sonrasına yerleşen, başta işi dağıtan ve çalışma sırasında child flow step'lerini (farklı `effort` varyantlarıyla: `low` / `medium` / `high` / `max` vb.) dinamik ekleyip kaldıran bir **orchestrator bölgesi**. Orchestrator hem kendi açtığı child step'leri hem de flow'da önceden tanımlı normal iş / review / gate step'lerini kaldırabilir.
- **User (Kullanıcı):** Büyük veya önceden parçalanması zor kodlama işlerini çalıştıran flow sahibi; aynı bölgeyi kodlayan paralel kodcu ajanlar birbirlerinin değişikliklerinden canlı haberdar olur.
- **Why now (Neden şimdi):** Statik `analyze → per_task code` planı kodlama sırasında keşfedilen yeni işleri, gereksizleşen adımları ve paralel kodcuların aynı bölgede birbirinin işini bozmasını yönetemiyor; amaç swarm/orchestrator-worker desenini warp-flow'un denetlenebilir akışına taşımaktır.
- **Success (Başarı ölçütü):**
  - Orchestrator onaylı backlog'dan child `code` step'leri açabiliyor; her child `code` step'i bir task dosyasına ve kendi git branch/worktree kimliğine bağlı (`**Branch:**` kaydı ve mevcut worktree kuralları korunur).
  - Birbirine mesaj gönderen kodcuların mesajları alıcının aktif turuna **`steer`** ile ulaşıyor ve aynı alana dokunan ajanlar değişikliklerini buna göre ayarlayabiliyor.
  - Run kapatılıp resume edildiğinde dinamik grafik, intent'ler, mesajlar ve disposition kayıtları `.scratch/<slug>/` altından eksiksiz devam ediyor.
  - Kod mevcut gate → sıralı merge (barrier) → deterministik `summary` → `approve-result` → `cleanup` zincirinden geçiyor.
- **Constraint (Bağlayıcı sınırlar):**
  - **Tek yazar scheduler:** Ajanlar yalnızca `.scratch/<slug>/` altına yapılandırılmış niyet (intent) kayıtları bırakır (`add_step`, `remove_step`, `set_effort`, `send_message`, `finish` vb.). Grafiği değiştirme, oturum açma/kapama, `send_prompt` ve `steer` uygulaması yalnızca scheduler tarafından yapılır. Ajanlar doğrudan warp-agent kapısına bağlanmaz.
  - **Flow dosyaları sabit kalır:** `.flow/*.toml` run sırasında asla değiştirilmez. Başlangıçta pin'lenen workflow taban kalır; dinamik değişiklikler run'a özgü overlay / event log ve `run.md` kayıtları olarak `.scratch/<slug>/` altında tutulur.
  - **Çalışma alanı ve merge disiplini:** Paralel kodcular ayrı git worktree/branch'lerde çalışır ("bir step = bir klasör"). Mesajlaşma çakışmaları merge anında değil kodlama sırasında önlemek içindir. Merge bir barrier olarak kalır.
  - **Dokunulmaz adımlar:** `approve-plan`, `approve-result`, `merge`, `summary` ve `cleanup` orchestrator tarafından kaldırılamaz. Görevi iptal edilen task'ın `merge`'i silinmek yerine `skipped` olur. Çoktan `done` olmuş adımların geçmiş kaydı silinmez; çalışan bir adım kaldırılırsa scheduler oturumu keser ve disposition'ı kaydeder. Kaldırılan adımların bağımlılıkları mevcut "şeffaf/disabled adım" kuralıyla bağımlı adımlara devredilir.
  - **Bölgenin kapanması:** Orchestrator açık bir `finish` niyeti yazınca bölgeye yeni child ekleme kapanır. Aktif kalan child task'lar (ve bölge içindeki ilgili adımlar) terminal duruma ulaşınca orchestrator `done` olur ve downstream adımlar (`review`/`merge` vb.) başlar.
  - **`steer` kısıtı:** Harness `steer` desteklemiyorsa mesaj sessizce `queue`'ya düşmez; varsayılan davranış fail-closed (`block` / repair, ADR-0017) olur. Ana hedef harness OpenCode v2'dir; orada `queue` ile düşürülen inbox öğesi `update_inbox` ile `steer`'e çevrilir. Tur takibi steer edilen mesajı "step'in turu bitti" sanmayacak şekilde uyarlanır.
- **Out of scope (Kapsam dışı):**
  - Ajanların doğrudan warp-agent kapısına bağlanması veya `.flow` dosyalarını yazması.
  - Ortak tek checkout'ta paralel kod yazımı.
  - Farklı orchestrator'lar veya farklı run'lar arası mesajlaşma.
  - İlk sürümde her harness adaptörüne özel `steer` desteği yazmak.
