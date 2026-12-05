# Firmware patches (prototype)

Patches RustPlug applies to Ferrite for its test firmware. They are not part of official Ferrite. A build with them
says "Unofficial" on the radio, and Ferrite doesn't take bug reports from it. Don't share such a build under the
Ferrite name (see Ferrite's TRADEMARKS.md).

| Patch | Ferrite | What it adds |
|---|---|---|
| `0001-SCOPE-…` | v0.9.10 | `SCOPE` (0x7E): the band scope's bars over the link, for RustPlug's Waterfall page |

Build (WSL):

```bash
git clone ~/ferrite-build-0.9.10 ~/rustplug-fw && cd ~/rustplug-fw
git checkout -b rustplug/waterfall v0.9.10 && git am ~/path/to/rustplug/fw-patches/*.patch
cargo test -p ferrite-app --lib link::
cd ~/path/to/rustplug
cargo run --offline --release -p rustplug-fw-studio --bin rustplug-fw -- build tx --ferrite-dir ~/rustplug-fw --out-dir target/waterfall-fw
```

Flash `target/waterfall-fw/ferrite-tx.ffw` with Firmware Studio → Choose .ffw… (it is unsigned). To go back,
flash official Ferrite from ferritefw.dev.
