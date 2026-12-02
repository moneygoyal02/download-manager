# Phase 4A — the dependency graph as planned

Resolved on 2026-12-02 from a throw-away manifest that named the direct dependencies of
`docs/phase-4a-plan.md` §6.1, with every option of Decision A included. Nothing in this list is in
the workspace yet. The versions are what crates.io offered that day; the lockfile written when the
work starts decides the final ones, and `cargo xtask licenses` then produces the full inventory for
the phase report.

Counts are third-party crates in the graph of the engine's own code, with ordinary and build
dependencies. Licences are as each crate declares them.

| Graph | Crates |
|---|---|
| Windows, production | 104 |
| Windows, tests added | 123 |
| Linux, production | 102 |
| macOS, production | 105 |

The whole graph, tests included, was built once on the development machine with the installed tools
(MSVC 14.29, Windows 10 SDK): nothing needs to be installed.

One crate is outside the licence policy: `webpki-roots` (CDLA-Permissive-2.0). It is needed only by
option 2 of Decision A.

## 1. Already built on Windows for the existing workspace (66)

In the lockfile and compiled today, mostly for the desktop framework. The engine uses the same versions.

| Licence | Crates | Names and versions |
|---|---|---|
| MIT OR Apache-2.0 | 32 | `base64` 0.23.1, `bitflags` 2.13.2, `block-buffer` 0.12.1, `cc` 1.12.0, `cfg-if` 1.0.5, `cpufeatures` 0.3.1, `crc32fast` 1.5.6, `crypto-common` 0.2.2, `digest` 0.11.3, `displaydoc` 0.2.7, `find-msvc-tools` 0.1.16, `flate2` 1.1.11, `form_urlencoded` 1.2.3, `hybrid-array` 0.4.15, `idna` 1.1.0, `itoa` 1.0.19, `libc` 0.2.191, `log` 0.4.35, `once_cell` 1.21.4, `percent-encoding` 2.3.2, `proc-macro2` 1.0.107, `quote` 1.0.47, `sha2` 0.11.3, `shlex` 2.0.1, `smallvec` 1.16.6, `socket2` 0.6.5, `stable_deref_trait` 1.2.1, `syn` 3.0.10, `typenum` 1.20.1, `url` 2.5.9, `windows-link` 0.2.1, `windows-sys` 0.61.2 |
| Unicode-3.0 | 18 | `icu_collections` 2.4.0, `icu_locale_core` 2.4.0, `icu_normalizer` 2.4.0, `icu_normalizer_data` 2.4.0, `icu_properties` 2.4.0, `icu_properties_data` 2.4.0, `icu_provider` 2.4.0, `litemap` 0.8.3, `potential_utf` 0.1.6, `tinystr` 0.8.5, `writeable` 0.6.4, `yoke` 0.8.4, `yoke-derive` 0.8.4, `zerofrom` 0.1.8, `zerofrom-derive` 0.1.8, `zerotrie` 0.2.5, `zerovec` 0.11.9, `zerovec-derive` 0.11.7 |
| MIT | 8 | `bytes` 1.12.2, `mio` 1.2.5, `simd-adler32` 0.3.10, `synstructure` 0.14.0, `tokio` 1.54.1, `tokio-macros` 2.7.2, `tracing` 0.1.44, `tracing-core` 0.1.36 |
| Apache-2.0 OR MIT | 5 | `const-oid` 0.10.3, `idna_adapter` 1.2.2, `pin-project-lite` 0.2.18, `utf8_iter` 1.1.0, `utf_types` 1.0.0 |
| (MIT OR Apache-2.0) AND Unicode-3.0 | 1 | `unicode-ident` 1.0.27 |
| 0BSD OR MIT OR Apache-2.0 | 1 | `adler2` 2.0.1 |
| MIT OR Zlib OR Apache-2.0 | 1 | `miniz_oxide` 0.9.1 |

## 2. In the lockfile, built on Windows for the first time (21)

The desktop framework names these for platforms this project does not build, so they are locked but have
never been compiled here, and the licence check has so far listed them as "not built" without judging them.

| Licence | Crates | Names and versions |
|---|---|---|
| MIT | 11 | `http-body` 1.1.0, `http-body-util` 0.1.5, `hyper` 1.13.0, `hyper-util` 0.1.21, `slab` 0.4.12, `tower` 0.5.3, `tower-http` 0.6.11, `tower-layer` 0.3.3, `tower-service` 0.3.3, `try-lock` 0.2.5, `want` 0.3.2 |
| MIT OR Apache-2.0 | 7 | `futures-channel` 0.3.34, `futures-core` 0.3.34, `futures-task` 0.3.34, `futures-util` 0.3.34, `httparse` 1.10.1, `ipnet` 2.12.3, `reqwest` 0.13.5 |
| Apache-2.0 | 1 | `sync_wrapper` 1.0.2 |
| Apache-2.0 OR MIT | 1 | `atomic-waker` 1.1.2 |
| Zlib OR Apache-2.0 OR MIT | 1 | `tinyvec` 1.13.3 |

## 3. New to the lockfile (17)

`getrandom` 0.2.17 and `http` 1.6.0 are second versions of crates that are already locked in another version.

| Licence | Crates | Names and versions |
|---|---|---|
| MIT OR Apache-2.0 | 6 | `getrandom` 0.2.17, `http` 1.6.0, `httpdate` 1.0.3, `rustls-pki-types` 1.16.0, `rustls-platform-verifier` 0.7.1, `tokio-rustls` 0.26.6 |
| Apache-2.0 OR ISC OR MIT | 3 | `hyper-rustls` 0.27.10, `rustls` 0.23.46, `rustls-native-certs` 0.8.5 |
| ISC | 2 | `rustls-webpki` 0.103.17, `untrusted` 0.9.0 |
| (MIT OR Apache-2.0) AND Unicode-3.0 | 1 | `unicode-normalization` 0.1.26 |
| Apache-2.0 AND ISC | 1 | `ring` 0.17.14 |
| Apache-2.0 OR MIT | 1 | `zeroize` 1.9.2 |
| BSD-3-Clause | 1 | `subtle` 2.6.1 |
| CDLA-Permissive-2.0 | 1 | `webpki-roots` 1.0.12 |
| MIT | 1 | `schannel` 0.1.30 |

## 4. Tests only (19)

Never part of a product build: certificate generation for the test server, and property tests.

| Licence | Crates | Names and versions |
|---|---|---|
| MIT OR Apache-2.0 | 17 | `chacha20` 0.10.2, `core_detect` 1.0.0, `deranged` 0.5.9, `getrandom` 0.4.3, `num-conv` 0.2.2, `num-traits` 0.2.19, `powerfmt` 0.2.1, `proptest` 1.12.0, `rand` 0.10.4, `rand_core` 0.10.1, `rand_xorshift` 0.5.0, `rcgen` 0.14.10, `regex-syntax` 0.8.12, `time` 0.3.55, `time-core` 0.1.9, `unarray` 0.1.4, `yasna` 0.6.0 |
| Apache-2.0 OR MIT | 1 | `autocfg` 1.5.1 |
| MIT | 1 | `pem` 4.0.0 |

## 5. Linux and macOS only (5)

Reading the system's list of certificate authorities on those systems. Not built on this machine.

| Licence | Crates | Names and versions |
|---|---|---|
| MIT OR Apache-2.0 | 5 | `core-foundation` 0.10.1, `core-foundation-sys` 0.8.7, `openssl-probe` 0.2.2, `security-framework` 3.7.0, `security-framework-sys` 2.17.0 |

## 6. Present in the lockfile but never built

Cargo's lockfile also records optional parts that are switched off and crates for every platform a
dependency supports. 58 packages of the planned lockfile are of that kind, 30 of them new to it. They are
not compiled, not linked and not shipped, and the licence check lists them as "not built".

One of them is outside the licence policy, whichever option of Decision A is chosen:

| Crate | Licence | Named by | For |
|---|---|---|---|
| `webpki-root-certs` 1.0.12 | CDLA-Permissive-2.0 | `rustls-platform-verifier` | WebAssembly only |

The 30 that are new to the lockfile: `asn1-rs` 0.7.2, `asn1-rs-derive` 0.6.0, `asn1-rs-impl` 0.2.0, `bit-vec` 0.9.1, `data-encoding` 2.11.1, `der-parser` 10.0.0, `jni` 0.22.4, `jni-macros` 0.22.4, `minimal-lexical` 0.2.1, `nom` 7.1.3, `num-bigint` 0.4.8, `num-integer` 0.1.47, `oid-registry` 0.8.1, `rusticata-macros` 4.1.0, `rustls-platform-verifier-android` 0.2.0, `simd_cesu8` 1.2.0, `simdutf8` 0.1.5, `synstructure` 0.13.2, `webpki-root-certs` 1.0.12, `windows-sys` 0.52.0, `windows-targets` 0.52.6, `windows_aarch64_gnullvm` 0.52.6, `windows_aarch64_msvc` 0.52.6, `windows_i686_gnu` 0.52.6, `windows_i686_gnullvm` 0.52.6, `windows_i686_msvc` 0.52.6, `windows_x86_64_gnu` 0.52.6, `windows_x86_64_gnullvm` 0.52.6, `windows_x86_64_msvc` 0.52.6, `x509-parser` 0.18.1.
