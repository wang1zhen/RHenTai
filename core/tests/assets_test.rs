#![cfg(feature = "test-http-origin")]

use serde_json::json;

#[tokio::test]
async fn binary_fetch_keeps_bytes_and_enforces_redirect_size_and_content_boundaries() {
    use rhentai_core::site::{SiteClient, SiteClientConfig};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    for (response, succeeds) in [
        ([b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n".as_slice(), b"\x89PNG\r\n\x1a\n\xff\0"].concat(), true),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n<html></html>".to_vec(), false),
        (b"HTTP/1.1 302 Found\r\nLocation: http://evil.example/leak\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(), false),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\nConnection: close\r\n\r\n".to_vec(), false),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let serve = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                assert_eq!(stream.read(&mut byte).await.unwrap(), 1);
                request.push(byte[0]);
                assert!(request.len() < 16384);
            }
            assert!(!String::from_utf8_lossy(&request).to_ascii_lowercase().contains("cookie:"));
            stream.write_all(&response).await.unwrap();
        });
        let client = SiteClient::new(SiteClientConfig { test_origin: Some(origin.parse().unwrap()), ..SiteClientConfig::default() }).unwrap();
        client.set_cookies(serde_json::from_value(json!([
            {"name":"ipb_member_id","value":"100","domain":"e-hentai.org","path":"/","secure":true},
            {"name":"ipb_pass_hash","value":"SYNTH_SECRET","domain":"e-hentai.org","path":"/","secure":true}
        ])).unwrap()).unwrap();
        let result = client.fetch_asset_bytes(&format!("{origin}/image")).await;
        assert_eq!(result.is_ok(), succeeds);
        if succeeds { assert_eq!(result.unwrap(), b"\x89PNG\r\n\x1a\n\xff\0"); }
        serve.await.unwrap();
    }
}
