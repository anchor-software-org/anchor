//! Centralized TLS crypto-provider selection for `anchor-sdk`.
//!
//! All `rustls` crypto-provider lookups go through this module so switching
//! between `ring`, `aws-lc-rs`, or a caller-installed `CryptoProvider` never
//! requires touching transport or endpoint code.

use std::sync::Arc;

use rustls::crypto::CryptoProvider;

#[cfg(not(any(feature = "crypto-ring", feature = "crypto-aws-lc-rs")))]
compile_error!("Enable at least one crypto feature on `anchor-sdk`: `crypto-ring` or `crypto-aws-lc-rs`.");

/// Build the compile-time selected fallback `CryptoProvider`.
///
/// Prefers `aws-lc-rs` (post-quantum capable) when enabled; otherwise falls
/// back to `ring`.
pub fn builtin_provider() -> CryptoProvider {
    #[cfg(feature = "crypto-aws-lc-rs")]
    {
        rustls::crypto::aws_lc_rs::default_provider()
    }

    #[cfg(all(not(feature = "crypto-aws-lc-rs"), feature = "crypto-ring"))]
    {
        // `rustls` 0.23.48 deprecated `ring::default_provider()` because `ring`
        // lacks post-quantum key exchange. Keeping `ring` as the default feature
        // avoids requiring CMake/aws-lc-sys on cross-compilation targets while
        // `crypto-aws-lc-rs` provides a 1-flag upgrade path.
        #[allow(deprecated)]
        rustls::crypto::ring::default_provider()
    }
}

/// Return the process-wide installed `CryptoProvider`, or the compile-time
/// built-in provider if none has been installed yet.
pub fn default_provider() -> Arc<CryptoProvider> {
    CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| Arc::new(builtin_provider()))
}

/// Install the built-in `CryptoProvider` as the process-wide default if no
/// provider has been installed by the host application yet.
pub fn install_default_provider() {
    if CryptoProvider::get_default().is_none() {
        let _ = builtin_provider().install_default();
    }
}
