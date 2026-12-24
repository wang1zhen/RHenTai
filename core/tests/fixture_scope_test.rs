#![cfg(feature = "test-http-origin")]

use rhentai_core::site::{SiteClient, SiteClientConfig};
use rhentai_core::ErrorCode;

#[test]
fn fixture_certificates_cannot_change_tls_trust_without_https_loopback_scope() {
    let certificate =
        reqwest::Certificate::from_pem(include_bytes!("fixtures/fixture-ca.pem")).unwrap();
    for origin in [
        None,
        Some("https://e-hentai.org"),
        Some("http://127.0.0.1:12345"),
        Some("https://localhost:12345"),
    ] {
        let config = SiteClientConfig {
            test_origin: origin.map(|origin| origin.parse().unwrap()),
            test_root_certificate: Some(certificate.clone()),
            ..SiteClientConfig::default()
        };
        let error = SiteClient::new(config)
            .err()
            .expect("a non-loopback or non-TLS fixture must be rejected");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
    }
    let config = SiteClientConfig {
        test_origin: Some("https://127.0.0.1:12345".parse().unwrap()),
        test_root_certificate: Some(certificate),
        ..SiteClientConfig::default()
    };
    assert!(SiteClient::new(config).is_ok());
}
