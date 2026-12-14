# Anchor SDK

Anchor SDK contains native implementations of Anchor Protocol v2 (`anchor/2`).

The SDKs are source code in this repository. Clone the repository at a tagged
release and use the SDK you need:

```text
anchor-sdk/protocol/  Protocol schemas and conformance fixtures
anchor-sdk/rust/      Rust SDK with Quinn transport (`anchor-sdk`)
anchor-sdk/kotlin/    Kotlin/Android SDK with MsQuic transport (`:anchorSdk`)
anchor-sdk/swift/     Swift SDK with Network.framework QUIC transport
anchor-core/          Layer 3 actor core + `CapabilityProvider` registry (Rust)
```

## Status

Rust, Kotlin, and Swift all implement Anchor Protocol v2 (`anchor/2`):

- Protocol v2 message types generated from the canonical schemas
- invitation and pairing validation
- pinned-peer identity storage boundaries
- mutual-TLS QUIC transport adapters
- symmetric authenticated sessions (`SessionHello` / `SessionReady`)
- capability advertisement and negotiation (`SessionPeer::find_capability` in Rust, `SessionPeer.advertises` / `openCapabilityIfAdvertised` in Kotlin)
- typed reliable records, in-band bidirectional streams, and datagram flows

The host application supplies UI, OS permissions, local storage, and product
policy. For Rust hosts that want reusable device/session actors and a plugin
boundary for custom reverse-DNS capabilities (`dev.example.feature@1`), see
`CapabilityProvider` and `CapabilityRegistry` in `anchor-core/src/capabilities.rs`
(with end-to-end mTLS QUIC tests in `anchor-core/tests/custom_capabilities.rs`).

## Use the SDK from source

Clone the repository recursively and check out a release tag:

```bash
git clone --recurse-submodules <repository-url>
cd anchor
git checkout <release-tag>
```

### Rust (`anchor-sdk` and `anchor-core`)

Run the Rust SDK and Layer 3 core tests:

```bash
cd anchor-sdk/rust
cargo test

cd ../../anchor-core
cargo test
```

The `anchor-sdk` crate uses Quinn for QUIC and generates its Protocol v2 types
from `anchor-sdk/protocol/` during build. `anchor-core` layers typed handles
and the extensible `CapabilityProvider` / `CapabilityRegistry` API on top of
`anchor-sdk`.

### Kotlin / Android (`:anchorSdk`)

The Kotlin SDK is a Gradle Android library module inside `anchor/`. It requires
JDK 21 (provided by the repo root `devenv.nix`), Android SDK/NDK tooling, and
`protoc`:

```bash
cd anchor
./gradlew :anchorSdk:testDebugUnitTest
```

Build the MsQuic native library for an Android ABI before device/emulator
transport tests:

```bash
git submodule update --init anchor-sdk/kotlin/src/main/cpp/third_party/msquic
git -C anchor-sdk/kotlin/src/main/cpp/third_party/msquic submodule update --init submodules/quictls
./anchor-sdk/kotlin/scripts/build-msquic-android.sh "$ANDROID_NDK_ROOT" arm64-v8a
```

The script writes local `.so` build outputs under
`anchor-sdk/kotlin/src/main/jniLibs/`. These files are not stored in the
repository. The Kotlin SDK requires Android API 30 or newer.

### Swift

Swift development requires macOS/Xcode for Apple platform builds. Run the wire
and session tests with:

```bash
cd anchor-sdk/swift
swift test
```

Generate Swift Protocol v2 types when schemas change:

```bash
cd anchor-sdk/swift
bash scripts/generate-protobuf.sh
```

## Protocol reference

- [Protocol schemas and rules](protocol/README.md)
- [Transport contract](../docs/developer/protocol/transport-contract.md)

All SDKs must follow the canonical schemas and fixtures. Every capability must
use a reverse-DNS name, an independent major version, and explicit protobuf
`record_type_urls`. Do not add JSON or TCP side channels to an Anchor session.
