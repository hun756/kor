# KOR v0.1.0 Sürüm Notları

**Sürüm:** `v0.1.0` (seed generation 62) — `0.0.x` serisinin ardından kesilen ilk gerçek sürüm.
**KBC3 tel formatı:** değişmedi (`crates/kor-kir/` 0-diff). Yeni crate yok; `Cargo.lock` 0-diff.

## Öne Çıkanlar

- **`kor build --release`** — KOR_RELEASE kipinde `dbg(...)` çağrıları KIR indirmesinde **0 düğüme** silinir (argüman değerlendirmesi dahil yok); Cranelift `opt_level = speed` ile derler. Native `.exe`/`.dll` ve `wasm32` `.wasm` için geçerli.
- **`dbg(...)` güvenliği (Yasa 7)** — `pure func` içinde serbest; `forbids { Observability }` (veya `forbids { Diag }`) altında debug kipinde dahi **E0274**.
- **Modern `kor new` şablonları** — `--bin` (varsayılan): `kor.pkg` (`edition = "2026"`), `std.io.println($"...")`, `pure func` + `forbids { Blocking, Unbounded, Foreign }`, `@test`; üretilen proje sıfır düzenlemeyle `kor check`, `kor test`, `kor run`, `kor doc --md`, `kor audit --deny-untrusted` ve `kor build --release` kapılarından geçer. `--lib`: `@kabi` `export struct`/fonksiyonlu kütüphane; `kor build --shared`, `kor build --target wasm32 --shared`, `kor bind --c`, `kor bind --ts` ile doğrudan derlenir.
- **`kor test` birleşik koşucusu** — deterministik `(module, name)` keşif sırası, `--seed <u64>` (varsayılan deterministik `0xC0FFEE_2026`, rastgele değil), `--filter <substr>`, `--json` ile **`kor.test.v1`** makine şeması (`seed`, `passed`, `failed`, `tests: [{ module, name, status }]`). Bir test başarısız olsa bile diğerleri raporlanır; komut `exit 1` döner.
- **Altı makine şeması donduruldu** — tek E2E testle canlı projede doğrulandı: `kor.context.v1`, `kor.audit.v1`, `kor.audit.diff.v1`, `kor.doc.v1`, `kor.lsp.v1`, `kor.lock.v1` (+ `kor.test.v1`). `kor audit --deny-untrusted` artık platform katmanlarını (`sys.*` runtime, `std.*`) TCB sayıp kullanıcı kodunu ve kullanıcı bağımlılık paketlerini denetler.

## Doğrulama Rakamları

| Ölçüm | Değer |
| --- | --- |
| Seed gen 62 ham / zlib | 10.041.224 B / 4.663.193 B |
| SHA-256 (ham) | `77F6740487BA557D70A92890F1CC5D0F209622572E9B7C6C7785704C6356258C` |
| SHA-256 (zlib) | `DEFD23BBE18B014A1B15C385C014C71FFCD867044B6CD7E785E9621E3E0A73C0` |
| İstatistikler | lambdas 2643, regions 116219, nodes 634376, values 975177, types 2376 |
| Stage-0 conformance | 135/135 |
| Stage-1 conformance | 407/407 (pozitif 197/197) |
| Tescilli teşhis kodu | 72 (`spec/diagnostics/error-registry.toml`) |
| Bootstrap | `stage2 == stage3` sabit noktası (selftest 42) |
| Determinizm | `JOBS=1 == auto == rel == abs == abs_foreign_cwd == seed` SHA-256 bit-birebir |
| Soğuk self-emit | iç medyan 2541 ms (2591/2541/2508; ≤2580) / soğuk duvar medyanı 2557,8 ms (2627,8/2557,8/2523,7; ≤2750) |
| Native ↔ wasm32 parity | aynı KBC3'ten native `.exe` ve wasm32 Node/V8 canlı koşumu (örn. `v0.1.0` release testi) |

## Bilinen v0.1.0 Sınırları

- `Option<slice>` (`str?`/`T[]?`) iç ABI'de argüman/dönüş için gizli sret pointer kullanır; `@kabi` C ABI yüzeyi değişmedi. `kor1` kaynakları yeni `str?` dönüşlerini henüz kendi içinde kullanmıyor (tek-adım bootstrap kuralı).
- `kor doc` yalnızca `export` yüzeyi belgeler; `private` öğeler yalnızca LSP snapshot'ında yer alır.
- LSP snapshot her `didOpen`/`didChange`'de kor1 worker üzerinden taze üretilir; snapshot yoksa Rust tarafı mevcut semantik yollara düşer.
- `kor audit --diff` semver duvarı extern/raw envanterinde platform katmanlarını da listeler; `--deny-untrusted` kapısı ise kullanıcı kapsamıyla sınırlıdır.
- wasm32 allowlist'i OS env/cwd/thread host sembollerini bilinçli olarak dışarıda bırakır.
- `poly<I, inline: N>` kapasitesi derleme anında denetlenir (E0290); aşan somut tipler reddedilir.

## Sonraki Hedef: v0.2.0

- Tier-2 LLVM arka ucu + hiyerarşik RVSDG E-Graph orta ucu
- Tam MetaVM makroları (`@verify(maxStack, maxSteps)`)
- GPU profilleri (SPIR-V / WGSL / MSL / PTX)
- `.kabi` import tarafı (`import "bindings.h"`)
