# Third-party notices

The [Arzion copyright notice](LICENSE) applies to original project material. The following components retain their own terms.

| Bundled asset | License and attribution |
| --- | --- |
| Lucide icons | [ISC and MIT notices, including Feather](assets/lucide-license.txt) |
| Geist | [SIL Open Font License 1.1](assets/fonts/geist-license.txt) |
| JetBrains Mono | [SIL Open Font License 1.1](assets/fonts/jetbrainsmono-license.txt) |
| Space Grotesk | [SIL Open Font License 1.1](assets/fonts/spacegrotesk-license.txt) |

The checked-in [WebAssembly module](assets/live_bg.wasm) and [JavaScript bindings](assets/live.js) are built from the [Rust browser client](client/src/lib.rs). The [client notices](docs/client-licenses.txt) cover the packages in its [lockfile](client/Cargo.lock) and include the Rust standard library notice. See the [Rust project](https://rust-lang.org/policies/licenses/) for its licensing terms.

The native executable is built separately. The [native lockfile](Cargo.lock) records its dependencies. Review each dependency’s license and notices for the target platform when packaging a binary.

Codex, Claude Code, OpenCode, T3 Code, Git and Tailscale are external tools. This repository does not distribute them or their credentials.
