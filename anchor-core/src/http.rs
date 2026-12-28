use std::time::Duration;

/// Download at most `limit` bytes over HTTPS. Blocks, so call it off the async runtime.
pub fn get(url: &str, limit: u64, timeout: Duration) -> Result<Vec<u8>, ureq::Error> {
    // Plain HTTP is only for tests against this machine.
    let local = cfg!(debug_assertions) && url.starts_with("http://127.0.0.1:");
    let agent = ureq::Agent::config_builder()
        .https_only(!local)
        .tls_config(
            // Share the SDK's provider: a second one would make rustls panic.
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(anchor_sdk::crypto::default_provider())
                .build(),
        )
        .timeout_global(Some(timeout))
        .timeout_connect(Some(Duration::from_secs(10)))
        .user_agent("Anchor")
        .build()
        .new_agent();
    let mut response = agent.get(url).call()?;
    response.body_mut().with_config().limit(limit).read_to_vec()
}
